"""Audit the six trusted native packed-cursor binaries via SDK dxc -dumpbin.

Check emitted control/data flow around each index request. This is scoped
to the optimizer shapes in the experiment. It checks neither all arithmetic
nor the final hardware instruction schedule. Require the field and device
checks separately.
"""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from translation_packed_audit import Audit, HANDLE, LOOPS, UMIN, match, require
import translation_wave_work as wave

FIXED = (
    "8823bbad7b1509c3b37be6b741e27040e95c64cc96f5ec29d1e99590329a5c58",
    "71217b8715b97626b75edbe4f83c5475f70ebfc64a9ff2bd154a68338b95c47f",
)
# Per visit (start byte in 60-byte record, component mask), repeats included.
LONG = ((56, 1), (0, 7)) + ((12, 15), (44, 3), (28, 1)) * 2
SHORT = ((56, 1), (0, 15), (16, 15), (32, 3), (52, 1))
LOAD = ("call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32"
        "(i32 139, %dx.types.Handle ?, i32 ?, i32 undef, i8 #, i32 4)")
STORE = re.compile(r"call void @dx\.op\.rawBufferStore\.i32\(i32 140, %dx\.types\.Handle %(\d+), "
                   r"i32 %\d+, i32 undef, (?:i32 (?:%\d+|undef), ){4}i8 (\d+), i32 4\)")
PHI = re.compile(r"\[ (%\d+|-?\d+), %(\d+) \]")
CALLS = {"rawBufferLoad", "rawBufferStore", "createHandleFromBinding", "annotateHandle",
         "cbufferLoadLegacy", "binary", "setMeshOutputCounts", "emitIndices",
         "storeVertexOutput", "groupId", "flattenedThreadIdInGroup"}


def one(values, reason):
    items = list(values)
    require(len(items) == 1, reason)
    return items[0]


class Kernel(Audit):
    def __init__(self, text, trace, arm):
        require(text.count("define ") == 1 and 'target triple = "dxil-ms-dx"' in text
                and '!"ms", i32 6, i32 6' in text and "; NumThreads=(128,1,1)" in text,
                "wrong stage, model, entry count or group dimensions")
        super().__init__(wave.parse(text), False)
        self.arm, self.trace = arm, trace
        self.step = 4 if arm == "C" else 1
        self.loads, self.stores = [], []
        # Ignore the unsigned/signed no-overflow annotations for matching.
        # These checks establish the shape of accesses, not a poison proof.
        self.defs = {v: re.sub(r" (?:nuw|nsw)\b", "", s) for v, s in self.defs.items()}
        self.bindings = {}
        kinds = Counter()
        for b, lines in self.g.code.items():
            for val, op, _ in lines:
                name = wave.kind(op)
                if op.startswith("call "):
                    require(name in CALLS, "unexpected intrinsic")
                    kinds[name] += 1
                else:
                    require(name in {"br", "ret", "phi", "extractvalue", "icmp", "select",
                                     "and", "or", "xor", "shl", "lshr", "mul", "add", "sub"},
                            f"unexpected operation {name}")
                if name == "createHandleFromBinding":
                    reg, end, space, kind, idx = match(op, HANDLE + "createHandleFromBinding(i32 217, "
                        "%dx.types.ResBind { i32 #, i32 #, i32 #, i8 # }, i32 #, i1 false)")
                    require(end == reg == idx, "not a fixed singleton")
                    self.bindings[val] = (reg, space, kind)
                elif name == "rawBufferLoad":
                    handle, address, mask = match(op, LOAD)
                    require(mask in (1, 3, 7, 15), "invalid raw mask")
                    self.loads.append((b, val, self.view(handle, 11), address, mask))
                elif name == "rawBufferStore":
                    m = STORE.fullmatch(op)
                    require(m and self.view(int(m[1]), 4107) == (0, 1, 1), "unknown UAV write")
                    self.stores.append((b, int(m[2])))
                elif name == "phi":
                    self.phi(val)
        require(sorted(self.bindings.values()) ==
                [(0, 0, 2), (0, 1, 1), (0, 2, 0), (1, 2, 0), (2, 2, 0)], "changed bindings")
        require((kinds["setMeshOutputCounts"], kinds["storeVertexOutput"], kinds["emitIndices"],
                 kinds["groupId"], kinds["flattenedThreadIdInGroup"]) == (1, 4, 1, 1, 1),
                "changed mesh writes or indices")

    def phi(self, v):
        b = self.owners[v][0]
        rows = PHI.findall(self.defs[v])
        edges = {int(pred): src for src, pred in rows}
        require(self.defs[v] == "phi i32 " + ", ".join(f"[ {s}, %{p} ]" for s, p in rows)
                and edges.keys() == self.pred[b] and len(edges) == len(rows), "bad phi edges")
        for pred, src in edges.items():
            if src.startswith("%"):
                require(self.owners[int(src[1:])][0] in self.dom[pred], "unavailable phi source")
        return edges

    def view(self, handle, shape):
        base, = self.need(handle, HANDLE + "annotateHandle(i32 216, %dx.types.Handle ?, "
                          + f"%dx.types.ResourceProperties {{ i32 {shape}, i32 0 }})")
        return self.bindings[base]

    def terms(self, v, depth=0):
        # Split constant and dynamic byte displacements regardless of add order.
        require(depth < 8, "unexpected address depth")
        add = re.fullmatch(r"add i32 %(\d+), (%?)(\d+)", self.defs[v])
        if not add:
            return [v], 0
        a, x = self.terms(int(add[1]), depth + 1)
        b, y = self.terms(int(add[3]), depth + 1) if add[2] else ([], int(add[3]))
        return a + b, x + y

    def bias(self, parts, shift):
        bias = one((v for v in parts if re.fullmatch(r"and i32 %\d+, 12", self.defs[v])), "bias")
        high, = self.need(bias, "and i32 ?, 12")
        source, = self.need(high, f"lshr i32 ?, {shift}")
        self.consistent("packed byte shifts", source)
        parts.remove(bias)
        return bias

    def row(self, v):
        self.need(v, "mul i32 ?, 912")
        self.consistent("source record base", v)

    def native_start(self, v, disp, depth=0):
        # DXC threads identical starts down several incoming paths of the
        # zero/equality-exit guard. Require an equivalent address on *each*.
        if self.defs[v].startswith("phi "):
            require(depth < 2, "unexpected native address join")
            for src in self.phi(v).values():
                require(src.startswith("%"), "literal native start")
                self.native_start(int(src[1:]), disp, depth + 1)
            return
        # 912*row has its low nibble clear (even with modular multiplication).
        # OR may therefore replace addition of 4, or a 0/4/8/12 bias; for
        # displacement 64, row*912 + 64 is still sixteen-byte aligned.
        if disp == 4:
            parts = list(self.need(v, "add i32 ?, ?"))
            self.bias(parts, 24)
            base, = self.need(one(parts, "four-byte field"), "or i32 ?, 4")
        else:
            if disp != 64:
                v, = self.need(v, f"add i32 ?, {disp}")
            parts = list(self.need(v, "or i32 ?, ?"))
            self.bias(parts, 24)
            base = one(parts, "native row")
            if disp == 64:
                base, = self.need(base, "add i32 ?, 64")
        self.row(base)

    def address(self, v, i, disp):
        parts, offset = self.terms(v)
        require(offset == 0, "displaced clamp or native start")
        if self.arm == "C":
            require(i in parts, "missing step-four counter")
            parts.remove(i)
            self.native_start(one(parts, "native source start"), disp)
            return
        bias = self.bias(parts, 24)
        subject, limit = self.need(one(parts, "clamp"), UMIN + "i32 ?, i32 ?)")
        self.need(limit, f"sub i32 2147483584, %{bias}")
        parts, offset = self.terms(subject)
        if disp == 4:
            require(offset == 0, "extra displacement")
            base = one((v for v in parts if re.fullmatch(r"or i32 %\d+, 4", self.defs[v])), "field")
            row, = self.need(base, "or i32 ?, 4")
            self.row(row)
        else:
            require(offset == disp, "source displacement")
            base = one((v for v in parts if re.fullmatch(r"mul i32 %\d+, 912", self.defs[v])), "base")
            self.row(base)
        parts.remove(base)
        index = one(parts, "source word cursor")
        self.need(index, f"and i32 %{i}, -4")

    def induction(self, h, outer, tail):
        candidates = []
        for v, op, _ in self.g.code[h]:
            if op.startswith("phi "):
                incoming = self.phi(v)
                if incoming[outer] == "0" and incoming[tail].startswith("%"):
                    step = int(incoming[tail][1:])
                    if self.defs[step] == f"add i32 %{v}, {self.step}":
                        candidates.append((v, step))
        i, step = one(candidates, "expected single induction")
        cond, = match(self.g.code[tail][-1][1], "br i1 ?, ")
        require(self.g.succ[tail][0] == h, "unrecognized latch polarity")
        if self.arm != "C":
            a, b = self.need(cond, "and i1 ?, ?")
            self.need(a, f"icmp ne i32 %{step}, ?")
            self.need(b, f"icmp ult i32 %{step}, 256")
            return i, None
        else:
            count, = self.need(cond, f"icmp ult i32 %{step}, ?")
            gate = one(self.pred[outer], "native loop entry")
            skip, = match(self.g.code[gate][-1][1], "br i1 ?, ")
            require(self.g.succ[gate][1] == outer and self.g.succ[outer] == (h,)
                    and self.owners[count][0] == gate, "changed native zero-trip check")
            self.need(skip, f"icmp eq i32 %{count}, 0")
            values = list(self.phi(count).values())
            require(len(values) == 3 and values.count("256") == 2, "changed native cap")
            clamped = one((x for x in values if x.startswith("%")), "bounded count")
            self.need(int(clamped[1:]), UMIN + "i32 ?, i32 256)")
            return i, count

    def part_entries(self, body, h, tail, i, count):
        if self.arm != "C":
            return [h]
        # The native induction has step four from zero. DXC uses bitwise
        # OR for the sub-index. Each false edge must skip that entire part,
        # going directly to the following guard (or outer-loop latch).
        entries = [h]
        guards = []
        for part in (1, 2, 3):
            at = one((v for v, op in self.defs.items() if op == f"or i32 %{i}, {part}"),
                     "unrolled position")
            less = one((v for v, op in self.defs.items() if op == f"icmp ult i32 %{at}, %{count}"),
                       "missing tail condition")
            gate = self.owners[less][0]
            require(gate in body and self.g.code[gate][-1][1] == f"br i1 %{less}, ",
                    "unused tail condition")
            start, _ = self.g.succ[gate]
            require(self.pred[start] == {gate} and start in body, "unrolled entry")
            guards.append(gate)
            entries.append(start)
        for gate, skip in zip(guards, [*guards[1:], tail]):
            require(self.g.succ[gate][1] == skip and gate in self.dom[skip], "unrolled bypass")
        return entries


    def cursor(self, h, outer, tail, i, fetch, word):
        # Every trip tests the low two bits. On the false path the only
        # available word must come from the previous trip's logical shift.
        raw, join = self.g.succ[h]
        require(raw == fetch and self.pred[fetch] == {h} and self.g.succ[fetch] == (join,)
                and join in self.dom[tail], "unguarded or bypassed cursor read")
        decision, = match(self.g.code[h][-1][1], "br i1 ?, ")
        phase, = self.need(decision, "icmp eq i32 ?, 0")
        self.need(phase, f"and i32 %{i}, 3")
        merged = one((v for v, op, _ in self.g.code[join] if op.startswith("phi ")
                      and self.phi(v)[fetch] == f"%{word}"), "cursor merge")
        previous = self.phi(merged)[h]
        require(previous.startswith("%"), "missing carry")
        carry = int(previous[1:])
        incoming = self.phi(carry)
        require(self.owners[carry][0] == h and incoming[outer] == "0"
                and incoming[tail].startswith("%"), "invalid cursor initial value")
        self.need(int(incoming[tail][1:]), f"lshr i32 %{merged}, 8")
        return merged

    def byte(self, v, i, word):
        if self.arm == "C" and self.defs[v] == f"lshr i32 %{word}, 24":
            return 3
        shifted, = self.need(v, "and i32 ?, 255")
        if self.arm == "A":
            n, = self.need(shifted, f"lshr i32 %{word}, ?")
            mul, = self.need(n, "and i32 ?, 24")
            self.need(mul, f"shl i32 %{i}, 3")
        elif self.arm == "B":
            require(shifted == word, "not using the cursor low byte")
        elif shifted != word:
            n, = self.need(shifted, f"lshr i32 %{word}, #")
            require(n in (8, 16, 24), "wrong constant byte shift")
            return n // 8
        return 0

    def loop(self, k, h):
        body = {b for b in self.g.code if h in self.loops[b]}
        tail = one(self.pred[h] & body, "loop latch")
        outer = one(self.pred[h] - body, "initial edge")
        require(all(self.pred[b] <= body for b in body - {h}) and
                all(set(self.g.succ[b]) <= body for b in body - {tail}) and
                len(self.g.succ[tail]) == 2 and self.g.succ[tail][1] not in body, "extra loop edge")
        i, count = self.induction(h, outer, tail)
        entries = self.part_entries(body, h, tail, i, count)
        reads = [row for row in self.loads if row[0] in body]
        fetch, source, _, address, mask = one((r for r in reads if r[2] == (2, 2, 0)), "index SRV")
        require(mask == 1, "source must read one DWORD")
        disp, bias, _ = LOOPS[k]
        self.address(address, i, disp)
        word = one(self.uses[source], "index extract")
        self.need(word, f"extractvalue %dx.types.ResRet.i32 %{source}, 0")
        if self.arm == "B":
            word = self.cursor(h, outer, tail, i, fetch, word)
        else:
            require(fetch == h, "source must load once per outer trip")
        fields = Counter()
        for block, result, view, address, mask in reads:
            if result == source:
                continue
            require(view == (1 - k // 2, 2, 0), "record stream mismatch")
            terms, start = self.terms(address)
            self.bias(terms, bias)
            record, = self.need(one(terms, "record base"), "mul i32 ?, 60")
            part = self.byte(record, i, word)
            require(entries[part] in self.dom[block], "reading beyond selected native part")
            fields[part, start, mask] += 1
        shape = SHORT if k % 2 else LONG
        require(fields == Counter((part, start, mask) for part in range(self.step)
                                  for start, mask in shape), "record offsets, components or repeats")
        if self.trace:
            stores = [mask for b, mask in self.stores if b in body]
            require(Counter(stores) == Counter(([3] + [m for _, m in shape[1:]]) * self.step),
                    "trace masks")
        return {"source_offset": disp, "head": h, "source": fetch, "tail": tail,
                "increment": self.step, "record_sites": sum(fields.values())}

    def verify(self):
        require(len(self.tails) == 4 and all(len(self.loops[b]) <= 1 for b in self.g.code),
                "expected four non-nested loops")
        heads = [b for b in self.g.code if b in self.loops[b]]
        # C puts a zero-trip gate in front of each loop. It is that gate,
        # rather than the optional first iteration, that dominates the next.
        gates = heads if self.arm != "C" else [
            one(self.pred[one((p for p in self.pred[h] if not self.loops[p]), "preheader")],
                "native gate") for h in heads]
        require(len(heads) == 4 and all(h in self.dom[t] for h, t in zip(gates, gates[1:])),
                "changed traversal order")
        require(all(self.loops[b] for b, *_ in self.loads), "speculative raw load outside loops")
        outside = [m for b, m in self.stores if not self.loops[b]]
        require((self.trace and not outside) or
                (not self.trace and outside == [15] and len(self.stores) == 1), "unexpected output")
        loops = [self.loop(k, h) for k, h in enumerate(heads)]
        return {"loops": loops, "reads": len(self.loads), "stores": len(self.stores),
                "blocks": len(self.g.code), "instructions": sum(map(len, self.g.code.values()))}


def audit(folder, dxc):
    results = {}
    digests = set()
    for trace in range(2):
        for arm, name in enumerate("ABC"):
            stem = f"ms{trace}{arm}"
            path = folder / (stem + ".dxil")
            require(0 < path.stat().st_size <= 1 << 20, "binary size")
            original = path.read_bytes()
            digest = sha256(original).hexdigest()
            require(digest not in digests and (arm or digest == FIXED[trace]), "wrong fixed or duplicate")
            digests.add(digest)
            text = subprocess.run([str(dxc), "-dumpbin", str(path)], capture_output=True,
                                  text=True, check=True, timeout=20).stdout
            require(original == path.read_bytes(), "shader changed during inspection")
            try:
                results[stem] = {"sha256": digest, **Kernel(text, trace, name).verify()}
            except (KeyError, IndexError, ValueError) as exc:
                raise ValueError(f"{stem} {exc}") from exc
    return {"scope": "synthetic mesh index and record access structure only", "modules": results}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--dxc", type=Path, default="dxc.exe")
    args = parser.parse_args()
    print(json.dumps(audit(args.folder.resolve(), args.dxc), indent=2))
