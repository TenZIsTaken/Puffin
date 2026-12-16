"""Reconstruct the five stats01 draw pairs. Consume archived DXIL with dxc
-dumpbin, simulate pure scheduling and emit structural counts only. No device,
shader compilation or cache changes. See docs/windows-shader-work.md.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
import json
from pathlib import Path
import re
import struct
import subprocess
import tempfile

from translation_indexed_srvs import verify


BUILD = "c5a200bb2360-20261215213957"
# Frozen probe's shader_cache::build, specific to the settings and source
# snapshot used in stats01. Every file is checked against its derived key.
COMPILER = bytes.fromhex("72551d8ee738f92ebe9dbd78951c60d6f03a7fb81f89df22f742f0d21c629bdf")
REPLACEMENT = "7c649c422f6208e4"
REPLACEMENT_DIGEST = "104f3b4fe5710bbbb8ded6eab537f1e48ac7ed74bc4ce79556f10a35cb11664e"
MAX_BYTES = 16 << 20


def containers(path, keys):
    from blake3 import blake3

    found = {}
    with path.open("rb") as stream:
        if stream.read(8) != b"VICPSHD1":
            raise ValueError("unsupported container stream")
        while header := stream.read(4):
            if len(header) != 4 or not 0 < (size := int.from_bytes(header, "little")) <= MAX_BYTES:
                raise ValueError("invalid container length")
            data = stream.read(size)
            if len(data) != size:
                raise ValueError("truncated container")
            key = blake3(data).hexdigest()[:16]
            if key in keys and found.setdefault(key, data) != data:
                raise ValueError("ambiguous title digest")
    if found.keys() != keys:
        raise ValueError("missing title containers")
    return found


def translated(cache, raw, name, stage, variant):
    from blake3 import blake3

    # Only 1cd9 has a by_hash rule in this set (BalancedRemat).
    rules = blake3(struct.pack("<QQ", 12, 7)).digest() if name == "1cd9bc634417a981" else bytes(32)
    key = blake3(variant.encode() + b"\0" + struct.pack("<I", 2)
                 + COMPILER + b"\1\0" + rules + raw).digest()
    path = cache / key.hex()[:2] / key.hex()[2:]
    if path.stat().st_size > MAX_BYTES:
        raise ValueError("unexpectedly large entry")
    record = path.read_bytes()
    if verify(record, key).stage != stage:
        raise ValueError("wrong VSH5 stage")
    size = struct.unpack_from("<I", record, 8)[0]
    return record[12:12 + size]


def disassemble(dxc, module, scratch):
    with tempfile.TemporaryDirectory(dir=scratch) as temp:
        path = Path(temp) / "module.dxil"
        path.write_bytes(module)
        return subprocess.run([str(dxc), "-dumpbin", str(path)], capture_output=True,
                              text=True, check=True, timeout=20).stdout


@dataclass
class Graph:
    code: dict
    succ: dict
    incoming: dict

    def liveness(self):
        """SSA sets after each instruction. Phi values are used on edges."""
        live = {b: set() for b in self.code}
        after = {}
        while True:
            changed = False
            for b in reversed(self.code):
                current = set()
                for t in self.succ[b]:
                    current.update(live[t])
                    current.update(self.incoming.get((b, t), ()))
                for j in reversed(range(len(self.code[b]))):
                    current_id, _, args = self.code[b][j]
                    after[b, j] = frozenset(current)
                    current.discard(current_id)
                    current.update(args)
                if current != live[b]:
                    live[b] = current
                    changed = True
            if not changed:
                break
        if live[0]:
            raise ValueError("undefined value at entry")
        return live, after

    def regions(self):
        preds = defaultdict(set)
        for b, targets in self.succ.items():
            for t in targets:
                preds[t].add(b)
        dom = {b: {0} if b == 0 else set(self.code) for b in self.code}
        changed = True
        while changed:
            changed = False
            for b in self.code:
                if b != 0:
                    new = set.intersection(*(dom[p] for p in preds[b])) | {b}
                    if dom[b] != new:
                        dom[b] = new
                        changed = True
        loops = defaultdict(set)
        tails = set()
        for tail, targets in self.succ.items():
            for head in targets:
                if head not in dom[tail]:
                    continue
                tails.add(tail)
                todo = [tail]
                while todo:
                    b = todo.pop()
                    if head not in loops[b]:
                        loops[b].add(head)
                        if b != head:
                            todo.extend(preds[b])
        return dom, loops, tails


def parse(text):
    """Accept the SDK's numeric, single-function DXIL dialect for this sample."""
    if text.count("define void @main() {") != 1:
        raise ValueError("expected one main")
    body = text.split("define void @main() {", 1)[1].split("\n}", 1)
    if len(body) != 2:
        raise ValueError("incomplete disassembly")
    code, successors, incoming = {0: []}, {}, defaultdict(set)
    b = 0
    for line in body[0].splitlines():
        if m := re.match(r"; <label>:(\d+)", line):
            b = int(m[1])
            if b in code:
                raise ValueError("duplicate block")
            code[b] = []
            continue
        line = line.split(";", 1)[0].strip()
        if not line:
            continue
        if b in successors:
            raise ValueError("operation after terminator")
        m = re.match(r"%(\d+) = (.*)$", line)
        value, op = (int(m[1]), m[2]) if m else (None, line)
        if op.startswith(("br ", "ret ")):
            successors[b] = tuple(map(int, re.findall(r"label %(\d+)", op)))
            op = op.split("label")[0]
        elif value is None and not op.startswith("call "):
            raise ValueError("unsupported statement")
        if op.startswith("phi "):
            pairs = re.findall(r"\[ ([^,]+), %(\d+) \]", op)
            if not pairs or len(pairs) != op.count("["):
                raise ValueError("unsupported phi")
            for src, pred in pairs:
                if src.startswith("%"):
                    incoming[int(pred), b].add(int(src[1:]))
            args = ()
        else:
            args = tuple(map(int, re.findall(r"%(\d+)", op)))
        code[b].append((value, op, args))
    if (code.keys() != successors.keys()
            or any(t not in code for targets in successors.values() for t in targets)
            or any(b not in successors.get(p, ()) for p, b in incoming)):
        raise ValueError("inconsistent edges")
    return Graph(code, successors, incoming)


def kind(op):
    call = re.search(r"@dx\.op\.(\w+)", op)
    return call[1] if call else op.split()[0]


def arithmetic(op):
    name = kind(op)
    if name == "unary":
        return not re.search(r"\(i32 8[3-6],", op)
    return name in {
        "icmp", "fcmp", "add", "sub", "mul", "shl", "ashr", "lshr", "and", "or",
        "xor", "select", "bitcast", "uitofp", "sitofp", "fmul", "fadd", "fsub",
        "fptoui", "fptosi", "legacyF16ToF32", "legacyF32ToF16", "tertiary", "binary",
    }


def schedule(graph, bounded):
    dom, loops, _ = graph.regions()
    live, _ = graph.liveness()
    users = defaultdict(set)
    moved = Counter()
    for (b, _), ids in graph.incoming.items():
        for v in ids:
            users[v].add(b)
    out = {n: [] for n in graph.code}
    for b in sorted(graph.code, key=lambda n: -len(dom[n])):
        for row in reversed(graph.code[b]):
            v, op, args = row
            target = b
            if v is not None and users[v] and arithmetic(op):
                common = set.intersection(*(dom[u] for u in users[v]))
                if b not in common:
                    raise ValueError("source fails dominance")
                dst = max((t for t in common if loops[t] <= loops[b]), key=lambda n: len(dom[n]))
                if dst != b and (not bounded or len(set(args) - live[dst]) <= 1):
                    target = dst
                    moved[kind(op)] += 1
                    live[dst].update(args)
            out[target].append(row)
            for arg in args:
                users[arg].add(target)
    for rows in out.values():
        rows.reverse()
        rows.sort(key=lambda r: not r[1].startswith("phi "))
    return Graph(out, graph.succ, graph.incoming), moved


def measure(graph):
    """Count live values, expanding tuples into their extracted results.

    Handles are omitted. No physical register or occupancy inference.
    """
    _, after = graph.liveness()
    _, _, tails = graph.regions()
    handles = set()
    parts = defaultdict(set)
    for rows in graph.code.values():
        for v, op, args in rows:
            if op.startswith("call %dx.types.Handle"):
                handles.add(v)
            if op.startswith("extractvalue "):
                parts[args[0]].add(v)

    def width(ids):
        expanded = set(ids) - handles
        for v in ids.intersection(parts):
            expanded.discard(v)
            expanded.update(parts[v])
        return len(expanded)

    return {
        "peak": max(map(width, after.values())),
        "tail_live": [width(after[b, len(graph.code[b]) - 1]) for b in sorted(tails)],
    }


def summarize(text):
    graph = parse(text)
    ops = Counter(kind(op) for rows in graph.code.values() for _, op, _ in rows)
    result = {
        "blocks": len(graph.code),
        "raw_reads": ops["rawBufferLoad"],
        "wave_ops": sum(n for k, n in ops.items() if k.startswith("wave")),
        "samples": sum(n for k, n in ops.items() if k.startswith("sample")),
        "indices": ops["emitIndices"],
        "vertex_writes": ops["storeVertexOutput"],
        "current": measure(graph),
    }
    if ops["setMeshOutputCounts"]:
        for bounded in (False, True):
            trial, moved = schedule(graph, bounded)
            result["bounded" if bounded else "unbounded"] = {
                **measure(trial), "moved": sum(moved.values()), "by_kind": dict(moved),
            }
    return result


def analyze(lab, dxc):
    from blake3 import blake3

    run = lab / "runs" / "stats01"
    report = json.loads((run / "profile.json").read_text(encoding="utf-8"))
    if report["build"] != BUILD or report["segment"] != "route":
        raise ValueError("wrong capture")
    pairs = []
    for key, row in report["heaviest"].items():
        if m := re.fullmatch(r"draws: (mesh|vertex) (\w{16}) \+ pixel (\w{16})", key):
            counts = report["pipeline_counters"]["programs"]["pixel " + m[3]]
            pairs.append({
                "stage": "ms" if m[1] == "mesh" else "vs",
                "first": m[2], "pixel": m[3], "printed_frames": row["frames"],
                "final_stage_counters": {k: counts[k] for k in (
                    "frames", "samples", "vs", "mesh_samples", "mesh", "primitives", "ps")},
            })
            if len(pairs) == 5:
                break
    keys = {r[k] for r in pairs for k in ("first", "pixel")}
    if len(keys) != 10 or REPLACEMENT not in keys:
        raise ValueError("unexpected top pairs")
    raw = containers(lab / "seed/cache/pipelines/created-shaders.bin", keys)
    cache = lab / "probe/cache/shaders"
    for row in pairs:
        for name, stage in [(row["first"], row["stage"]), (row["pixel"], "ps")]:
            if name == REPLACEMENT:
                variants = [(stage + "_inactive_base", "shader-replace-base.dxil")]
                module = (lab / "probe/shader-replace" / (name + ".pixel.dxil")).read_bytes()
                if blake3(module).hexdigest() != REPLACEMENT_DIGEST:
                    raise ValueError("wrong replacement")
                row["ps_replacement"] = summarize(disassemble(dxc, module, lab))
            else:
                variants = [(stage, "shader.dxil")]
                if stage == "ps" and row["stage"] == "ms":
                    variants.append(("ps_quad", "shader-quad-mask.dxil"))
            for key, variant in variants:
                data = translated(cache, raw[name], name, stage, variant)
                row[key] = summarize(disassemble(dxc, data, lab))
    return {"build": BUILD, "pairs": pairs}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("lab", type=Path)
    parser.add_argument("--dxc", default="dxc.exe")
    args = parser.parse_args()
    print(json.dumps(analyze(args.lab, args.dxc), indent=2))
