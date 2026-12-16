"""Verify late leader sharing in the three archived mesh translations.

Read private DXIL with dxc -dumpbin only. Reconstruct the entry split from
the control and require exact, ordered SSA correspondence through the new
diamond, every TGSM slot, all suffix instructions, branches and phi edges.
Compare binary interface parts separately. No compilation or device use.
"""
import argparse
from collections import Counter, defaultdict
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_wave_work as wave
from translation_table_audit import Listing, REF, require, stamp


STAGES = ("4d13d75c51c8ffca", "adc5c689b0552cc2", "b7a81f5b96f4ca93")
BARRIER = "call void @dx.op.barrier(i32 80, i32 9)"
FLAT = "call i32 @dx.op.flattenedThreadIdInGroup.i32(i32 96)"
HANDLE = r"call %dx\.types\.Handle @dx\.op\."
VALUE = r"(?:%\d+|-?\d+)"
READS = {
    "annotateHandle": {216}, "createHandleFromBinding": {217}, "createHandleFromHeap": {218},
    "bufferLoad.f32": {68}, "rawBufferLoad.f32": {139}, "rawBufferLoad.i32": {139},
    "sampleLevel.f32": {62}, "textureLoad.f32": {66}, "textureGather.f32": {73},
    "getDimensions": {72}, "waveReadLaneFirst.i32": {118},
    "binary.f32": {35, 36}, "binary.i32": {39, 40}, "binaryWithTwoOuts.i32": {42},
    "legacyF16ToF32": {131}, "legacyF32ToF16": {130}, "tertiary.f32": {46},
    "tertiary.i32": {49, 51, 52}, "unary.f32": {6, 7, 12, 13, 21, 22, 23, 24, 25, 26, 29},
}
OUTPUTS = {"setMeshOutputCounts": {168}, "emitIndices": {169},
           "storeVertexOutput.f32": {171}, "storeVertexOutput.i32": {171}}


class Mesh(Listing):
    """Use the table auditor's CFG, phi predecessor and dominance checks only."""

    def __init__(self, text):
        entry = "define void @main() {"
        require(text.count(entry) == 1 and len(re.findall("^define ", text, re.M)) == 1
                and "\n; Mesh Shader\n" in "\n" + text
                and "\n; NumThreads=(128,1,1)\n" in "\n" + text, "unsupported stage or group")
        head, rest = text.split(entry)
        body, tail = rest.split("\n}", 1)
        self.head = [line for line in head.splitlines() if line.strip()]
        self.tail = [line for line in tail.splitlines() if line.strip()]
        # The older graph parser only accepts void calls. Wrap stores while
        # parsing, keeping every operand and the original text for comparison.
        marker = "call __audit_store__ "
        require(marker not in body, "reserved text")
        for line in body.splitlines():
            op = line.split(";", 1)[0].strip()
            if op.startswith(("br ", "ret ")):
                require(re.fullmatch(r"ret void|br (?:label %\d+|i1 %\d+, label %\d+, label %\d+)", op),
                        "unsupported terminator")
        wrapped = re.sub(r"^([ \t]*)(store )", r"\1" + marker + r"\2", body, flags=re.M)
        self.g = wave.parse(entry + wrapped + "\n}")
        self.blocks = list(self.g.code)
        self.ops, self.owner, self.users = {}, {}, defaultdict(set)
        for rows in self.g.code.values():
            for j, (v, op, args) in enumerate(rows):
                rows[j] = (v, op.removeprefix(marker), args)
        self.check_ssa()

    def report(self):
        return dict(blocks=len(self.blocks), ssa=len(self.ops), pressure=wave.measure(self.g))


def metadata(a, b, words):
    require(all("addrspace(3)" not in line and "@lds" not in line
                and "@dx.op.barrier" not in line for line in a.head + a.tail),
            "control already has TGSM or a barrier")
    head, tail = b.head.copy(), b.tail.copy()
    for lines, item in (
        (head, f"@lds = external addrspace(3) global [{words} x i32], align 4"),
        (tail, "; Function Attrs: noduplicate nounwind"),
        (tail, "declare void @dx.op.barrier(i32, i32) #3"),
        (tail, "attributes #3 = { noduplicate nounwind }"),
    ):
        require(lines.count(item) == 1, "missing or ambiguous TGSM or barrier declaration")
        lines.remove(item)
    require(head == a.head and tail == a.tail, "changed SDK metadata or declarations")
    return stamp((head, tail))


def check_effects(a):
    outputs = Counter()
    for b in a.blocks[1:]:
        for v, op, _ in a.g.code[b]:
            name = op.split()[0]
            if name == "call":
                call = re.fullmatch(r"call [\w%.]+ @dx\.op\.([\w.]+)\(i32 (\d+), .*\)", op)
                allowed = READS if v is not None else OUTPUTS
                require(call and int(call[2]) in allowed.get(call[1], ()), "unapproved suffix call")
                if call[1] == "annotateHandle":
                    props = re.search(r"ResourceProperties \{ i32 (\d+), i32 \d+ \}\)$", op)
                    require(props and int(props[1]) in (*range(1, 12), 13, 14), "possible UAV")
                if v is None:
                    outputs[call[1]] += 1
            elif name == "getelementptr":
                require(re.fullmatch(r"getelementptr (\[\d+ x i32\]), \1\* @code, i32 0, i32 %\d+", op)
                        and any(line.startswith("@code = internal constant ") for line in a.head),
                        "unexpected pointer")
            elif name == "load":
                load = re.fullmatch(r"load i32, i32\* %(\d+), align 4", op)
                require(load and a.ops[int(load[1])].startswith("getelementptr "), "nonconstant load")
            else:
                require(name in {"add", "and", "ashr", "bitcast", "br", "extractvalue", "fadd", "fcmp",
                                 "fdiv", "fmul", "fptosi", "fptoui", "fsub", "icmp", "lshr", "mul",
                                 "or", "phi", "ret", "select", "shl", "sitofp", "sub", "udiv",
                                 "uitofp", "xor"}, "unapproved suffix instruction")
    require(outputs["setMeshOutputCounts"] == 1, "mesh count sites")
    return outputs


def split(a):
    """Prove the control's entry by data flow, starting at group constants.

    In this SDK dialect a masked raw read is an opaque tuple. A usable
    scalar exists only after an enabled component has been extracted.
    """
    entry = a.g.code[0]
    require(len(a.g.succ[0]) == 2 and 49 <= len(entry) <= 257, "entry shape")
    args, types, masks = {}, {}, {}
    varying, fixed, raw, flat = set(), set(), set(), []
    external = set()
    for v, op, src in entry[:-1]:
        require(v is not None, "entry effect")
        args[v] = set(src)
        if any(u is None or a.owner[u][0] != 0 for u in a.users[v]):
            external.add(v)
        if varying.intersection(src):
            varying.add(v)
        if op == FLAT:
            flat.append(v)
            varying.add(v)
            fixed.add(v)
            types[v] = "i32"
        elif re.fullmatch(r"call i32 @dx\.op\.groupId\.i32\(i32 94, i32 [012]\)", op):
            types[v] = "i32"
        elif m := re.fullmatch(HANDLE + r"createHandleFromBinding\(i32 217, %dx\.types\.ResBind "
                               r"\{ i32 (\d+), i32 \1, i32 (\d+), i8 ([02]) \}, i32 \1, i1 false\)", op):
            require(m[3] == "0" or (m[1], m[2]) == ("0", "0"), "unsupported CBV")
            types[v] = "cbv" if m[3] == "2" else "srv"
        elif re.fullmatch(HANDLE + rf"createHandleFromHeap\(i32 218, i32 {VALUE}, i1 false, i1 false\)", op):
            require(v not in varying, "lane-dependent heap handle")
            types[v] = "srv"
        elif m := re.fullmatch(HANDLE + r"annotateHandle\(i32 216, %dx\.types\.Handle %(\d+), "
                               r"%dx\.types\.ResourceProperties \{ i32 (\d+), i32 (\d+) \}\)", op):
            base, kind, extent = map(int, m.groups())
            if types[base] == "cbv":
                require(kind == 13 and extent in (32, 48), "unsupported b0")
                types[v] = "user"
            else:
                require(types[base] == "srv" and ((kind, extent) == (11, 0) or 1 <= kind <= 9),
                        "unexpected SRV")
                types[v] = "bytes" if kind == 11 else "texture"
        elif m := re.fullmatch(r"call %dx\.types\.CBufRet\.i32 @dx\.op\.cbufferLoadLegacy\.i32"
                               rf"\(i32 59, %dx\.types\.Handle %(\d+), i32 {VALUE}\)", op):
            require(v not in varying and types[int(m[1])] == "user", "unproved b0 access")
            types[v] = "CBufRet.i32"
            masks[v] = 15
            fixed.add(v)
        elif m := re.fullmatch(r"call %dx\.types\.ResRet\.(i32|f32) @dx\.op\.rawBufferLoad\.\1"
                               rf"\(i32 139, %dx\.types\.Handle %(\d+), i32 {VALUE}, "
                               r"i32 undef, i8 (1|3|7|15), i32 4\)", op):
            require(v not in varying and types[int(m[2])] == "bytes", "unproved raw read")
            types[v] = "ResRet." + m[1]
            masks[v] = int(m[3])
            raw.add(v)
        elif m := re.fullmatch(r"extractvalue %dx\.types\.([\w.]+) %(\d+), ([0-3])", op):
            base, component = int(m[2]), int(m[3])
            require(m[1] == types[base] and masks.get(base, 0) & (1 << component), "inactive extraction")
            types[v] = "float" if m[1].endswith(".f32") else "i32"
            if base not in raw:
                fixed.add(v)
        else:
            require(all(types[x] in {"i1", "i32", "float"} for x in src), "unsupported operand")
            if re.fullmatch(rf"icmp (?:eq|ne|[us](?:gt|lt|ge|le)) i32 {VALUE}, {VALUE}", op):
                types[v] = "i1"
            elif m := re.fullmatch(r"bitcast (float|i32) %(\d+) to (float|i32)", op):
                require(types[int(m[2])] == m[1] and m[1] != m[3], "bad bitcast")
                types[v] = m[3]
            else:
                require(re.fullmatch(rf"(?:add|sub|mul|or|and|xor) i32 {VALUE}, {VALUE}"
                                     rf"|(?:lshr|shl|ashr) i32 {VALUE}, (?:[0-9]|[12][0-9]|3[01])"
                                     rf"|select i1 %\d+, i32 {VALUE}, i32 {VALUE}"
                                     rf"|call i32 @dx\.op\.binary\.i32\(i32 (?:39|40), i32 {VALUE}, i32 {VALUE}\)"
                                     r"|call i32 @dx\.op\.tertiary\.i32\(i32 52, i32 4, i32 6, i32 %\d+\)", op),
                        "unknown operation in uniformity proof")
                types[v] = "i32"

    require(len(flat) == 1 and not raw.intersection(external), "flat ID or escaping raw tuple")
    fixed.update(v for v in external if a.ops[v].startswith("call %dx.types.Handle "))
    todo = list(fixed)
    while todo:
        new = args[todo.pop()] - fixed
        fixed.update(new)
        todo.extend(new)
    lanes = varying - fixed
    leaders = set(args) - fixed - lanes
    words = leaders.intersection(external.union(*(args[v] for v in lanes)))
    require(len(leaders) >= 48 and len(leaders & raw) >= 4 and 1 <= len(words) <= 8,
            "work or transfer bounds")
    require(all(types[v] in ("float", "i32", "i1") for v in words), "non-scalar transfer")
    ordered = lambda group: [v for v in args if v in group]
    return flat[0], ordered(fixed), ordered(leaders), ordered(lanes), [
        (v, types[v]) for v in ordered(words)], len(leaders & raw)


def compare(before, after):
    a, b = Mesh(before), Mesh(after)
    outputs = check_effects(a)
    flat, retained, leader, lane, words, loads = split(a)
    meta = metadata(a, b, len(words))
    require(len(b.blocks) == len(a.blocks) + 2, "unexpected added blocks")
    _, work, join = b.blocks[:3]
    require(b.g.succ[0] == (work, join) and b.g.succ[work] == (join,), "leader diamond")
    mapping = dict(zip(a.blocks, b.blocks[2:], strict=True))

    def rename(op):
        return REF.sub(lambda match: "%" + str(mapping[int(match[1])]), op)

    def take(rows, expected, result=True):
        v, op, _ = next(rows, (None, None, ()))
        require(op == expected and result == (v is not None), "operation, operand or transfer mismatch")
        return v

    def pair(rows, ids):
        for v in ids:
            mapping[v] = take(rows, rename(a.ops[v]))

    def end(rows):
        require(next(rows, None) is None, "unaccounted extra instruction")

    first, stores, reads = (iter(b.g.code[k]) for k in [0, work, join])
    pair(first, retained)
    cond = take(first, f"icmp eq i32 %{mapping[flat]}, 0")
    take(first, f"br i1 %{cond}, ", False)
    end(first)
    pair(stores, leader)
    take(reads, BARRIER, False)
    # Every source gets exactly one writer. Require separate, fixed, in-range
    # addresses for both GEPs and inverse casts. The reloaded values are the
    # only substitutions allowed past the barrier, including on phi edges.
    for slot, (v, ty) in enumerate(words):
        bits = mapping[v]
        if ty == "float":
            bits = take(stores, f"bitcast float %{bits} to i32")
        elif ty == "i1":
            bits = take(stores, f"zext i1 %{bits} to i32")
        array = f"[{len(words)} x i32]"
        gep = f"getelementptr {array}, {array} addrspace(3)* @lds, i32 0, i32 {slot}"
        ptr = take(stores, gep)
        take(stores, f"store i32 %{bits}, i32 addrspace(3)* %{ptr}, align 4", False)
        ptr = take(reads, gep)
        value = take(reads, f"load i32, i32 addrspace(3)* %{ptr}, align 4")
        if ty == "float":
            value = take(reads, f"bitcast i32 %{value} to float")
        elif ty == "i1":
            value = take(reads, f"trunc i32 %{value} to i1")
        mapping[v] = value
    take(stores, "br ", False)
    end(stores)
    pair(reads, lane)
    take(reads, rename(a.g.code[0][-1][1]), False)
    end(reads)

    # Match block identities and instruction definitions first so phi references
    # to later definitions and loop-carried values have stable correspondences.
    suffix = []
    for old in a.blocks:
        new = mapping[old]
        require(tuple(mapping[t] for t in a.g.succ[old]) == b.g.succ[new], "changed branch target")
        if old == 0:
            continue
        for (x, left, _), (y, right, _) in zip(a.g.code[old], b.g.code[new], strict=True):
            require((x is None) == (y is None), "changed assignment")
            if x is not None:
                mapping[x] = y
            suffix.append((old, x, left, right))
    require(len(set(mapping.values())) == len(mapping), "ambiguous mapping")
    for block, _, left, right in suffix:
        require(rename(left) == right, f"residual trace mismatch in block {block}")

    control, trial = a.report(), b.report()
    before_live, after_live = control["pressure"], trial["pressure"]
    require(before_live["tail_live"] == after_live["tail_live"], "loop tail liveness changed")
    return dict(before=control, after=trial, peak_delta=after_live["peak"] - before_live["peak"],
                metadata_sha256=meta, residual_sha256=stamp([r[:3] for r in suffix]),
                control_cfg_sha256=stamp(a.g.succ), mesh_outputs=outputs, leader_definitions=len(leader),
                leader_raw_reads=loads, retained_definitions=len(retained), lane_definitions=len(lane),
                transfer_types=[ty for _, ty in words], shared_bytes=4 * len(words), group_barriers=1)


def interface(data, shared_bytes):
    require(60 <= len(data) <= wave.MAX_BYTES and data[:4] == b"DXBC", "DXBC header")
    version, length, count = struct.unpack_from("<III", data, 20)
    require((version, length, count) == (1, len(data), 7), "container length or part count")
    parts = {}
    end = 60
    tags = (b"SFI0", b"ISG1", b"OSG1", b"PSG1", b"PSV0", b"HASH", b"DXIL")
    for offset, expected in zip(struct.unpack_from("<7I", data, 32), tags, strict=True):
        require(offset == end and offset + 8 <= len(data), "part offset")
        tag, size = struct.unpack_from("<4sI", data, offset)
        end = offset + 8 + size
        require(tag == expected and 0 < size and end <= len(data), "part layout")
        if tag != b"DXIL":
            parts[tag] = data[offset + 8:end]
    require(end == len(data), "trailing bytes")
    psv = parts[b"PSV0"]
    require(len(psv) >= 52 and struct.unpack_from("<II", psv) == (48, shared_bytes)
            and psv[28] == 13 and struct.unpack_from("<III", psv, 40) == (128, 1, 1),
            "PSV stage, shared bytes or thread count")
    parts[b"PSV0"] = psv[:4] + bytes(4) + psv[8:]
    return {k.decode(): sha256(v).hexdigest() for k, v in parts.items()}


def audit(before, after, dxc, suffix):
    stages = {}
    for stage in STAGES:
        filename = f"{stage}.{suffix}.dxil"
        inputs, dumps = [], []
        for folder in (before, after):
            path = folder / filename
            require(0 < path.stat().st_size <= wave.MAX_BYTES, "unexpected DXIL size")
            inputs.append(path.read_bytes())
            dumps.append(subprocess.run([str(dxc), "-dumpbin", str(path)], check=True,
                                        timeout=20, capture_output=True, text=True).stdout)
            require(inputs[-1] == path.read_bytes(), "DXIL changed during disassembly")
        try:
            proof = compare(*dumps)
            control = interface(inputs[0], 0)
            require(control == interface(inputs[1], proof["shared_bytes"]), "changed interface part")
            proof["normalized_interface_sha256"] = control
        except (ValueError, KeyError, IndexError) as exc:
            raise ValueError(f"{filename}: {exc}") from exc
        for key, data in zip(("before", "after"), inputs, strict=True):
            proof[key]["dxil_sha256"] = sha256(data).hexdigest()
        stages[stage] = proof
    return stages


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    parser.add_argument("--suffix", choices=("packed", "base", "both"), default="both")
    args = parser.parse_args()
    try:
        require(args.dxc and args.dxc.is_file(), "supply SDK dxc")
        suffixes = ("base", "packed") if args.suffix == "both" else (args.suffix,)
        result = {key: audit(args.before, args.after, args.dxc, key) for key in suffixes}
        print(json.dumps(dict(dxc_sha256=sha256(args.dxc.read_bytes()).hexdigest(), stages=result,
                              scope="Static proof on SDK-validated inputs. Live SSA omits handles and "
                              "expands extracted tuple fields. Group waits, divergence, register allocation, "
                              "occupancy, resource residency and execution speed remain unmeasured."), indent=2))
        require(all(p["peak_delta"] <= 0 for stages in result.values() for p in stages.values()),
                "independent live peak increased")
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
