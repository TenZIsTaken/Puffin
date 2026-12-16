"""Audit four 60-byte mesh record loops using SDK DXIL disassembly only.

Pass one or more folders containing 4d13d75c51c8ffca.{base,packed}.dxil.
This intentionally accepts just the observed compiler shapes. It neither
runs a shader nor infers dynamic traffic, physical registers or timing.
Blocks are zero-based in SDK listing order. SSA and residual instruction
positions omit the numeric block labels. Residual changes print a JSON
report but return failure, including arithmetic differences outside the
four loops. An unrecognized address or altered field rejects the pair.
"""

import argparse
from collections import Counter, defaultdict
from hashlib import sha256
from itertools import zip_longest
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_wave_work as wave


STEM = "4d13d75c51c8ffca"
# Head-relative block ordinals, byte fields. Each shape occurs in two SRV domains.
LONG = {0: (0, 4, 8, 56), 5: (12, 16, 20, 24, 44, 48), 8: (28,),
        10: (12, 16, 20, 24, 44, 48), 13: (28,)}
SHORT = {0: (56,), 1: (*range(0, 40, 4), 52)}
# Source byte offset, record bias bit shift, block shape.
LOOPS = ((24, 26, LONG), (4, 26, SHORT), (64, 28, LONG), (44, 28, SHORT))
REF = re.compile(r"%(\d+)\b")
LOAD = re.compile(r"call %dx\.types\.ResRet\.f32 @dx\.op\.rawBufferLoad\.f32"
                  r"\(i32 139, %dx\.types\.Handle %(\d+), i32 %(\d+), i32 undef, i8 (\d+), i32 4\)")
HANDLE = "call %dx.types.Handle @dx.op."
CBLOAD = "call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle "
CBPART = "extractvalue %dx.types.CBufRet.i32 "
PART = "extractvalue %dx.types.ResRet.f32 "
UBFE = "call i32 @dx.op.tertiary.i32(i32 52, "
UMIN = "call i32 @dx.op.binary.i32(i32 40, "


def require(ok, message):
    if not ok:
        raise ValueError(message)


def stamp(value):
    return sha256(json.dumps(value, separators=(",", ":"), sort_keys=True).encode()).hexdigest()


def match(op, template):
    """Full SDK expression match. '?' binds an SSA value, '#' an unsigned literal."""
    groups = re.escape(template).replace(r"\?", r"%(\d+)").replace(r"\#", r"(\d+)")
    m = re.fullmatch(groups, op)
    require(m, f"expected {template}, found {op}")
    return tuple(map(int, m.groups()))


def raw(op):
    m = LOAD.fullmatch(op)
    require(m, f"unrecognized raw read {op}")
    handle, address, mask = map(int, m.groups())
    require(mask in (1, 3, 7, 15), "noncontiguous or empty raw mask")
    return handle, address, tuple(i for i in range(4) if mask & (1 << i))


def record_fields(offset, lanes):
    fields = tuple(offset + lane*4 for lane in lanes)
    require(all(0 <= n < 60 and n % 4 == 0 for n in fields), "unaligned or out-of-record DWORD")
    return fields


class Audit:
    def __init__(self, graph, packed):
        self.g, self.packed = graph, packed
        self.order = {b: i for i, b in enumerate(graph.code)}
        self.defs, self.owners = {}, {}
        self.uses, self.pred = defaultdict(list), defaultdict(set)
        for b, rows in graph.code.items():
            for dst in graph.succ[b]:
                self.pred[dst].add(b)
            for j, (v, op, _) in enumerate(rows):
                if v is not None:
                    require(v not in self.defs and v not in graph.code, "duplicate SSA value or block")
                    self.defs[v], self.owners[v] = op, (b, j)
                for a in REF.findall(op):
                    self.uses[int(a)].append(v)
        reached, todo = set(), [0]
        while todo:
            b = todo.pop()
            if b not in reached:
                reached.add(b)
                todo.extend(graph.succ[b])
        require(reached == set(self.order) and not self.pred[0], "unreachable block or cycle at entry")
        self.dom, self.loops, self.tails = graph.regions()
        for b, rows in graph.code.items():
            for j, (_, _, args) in enumerate(rows):
                for arg in args:
                    require(arg in self.owners, "undefined SSA argument")
                    owner, pos = self.owners[arg]
                    require(owner in self.dom[b] and (owner != b or pos < j), "non-dominating definition")
        self.hidden, self.fields = set(), {}
        self.registry, self.summary = {}, []

    def need(self, v, pattern):
        require(v in self.defs, "missing definition")
        return match(self.defs[v], pattern)

    def consistent(self, key, value):
        require(self.registry.setdefault(key, value) == value, f"inconsistent {key}")
        return value

    def user_word(self, v, dense, wanted):
        # Both archived variants add the designated runtime zero to the row.
        buf, component = self.need(v, CBPART+"?, #")
        cb, row = self.need(buf, CBLOAD+"?, i32 ?)")
        number, zero = self.need(row, "add i32 #, ?")
        require(4*number+component == wanted and component < 4, "unexpected user word")
        zero_buf, = self.need(zero, CBPART+("?, 0" if dense else "?, 1"))
        self.need(zero_buf, CBLOAD+f"%{cb}, i32 {1 if dense else 4})")
        init, = self.need(cb, HANDLE+"annotateHandle(i32 216, %dx.types.Handle ?, "
                          + "%dx.types.ResourceProperties { i32 13, i32 "+("48" if dense else "80")+" })")
        self.need(init, HANDLE+"createHandleFromBinding(i32 217, %dx.types.ResBind "
                  "{ i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)")
        self.consistent("user buffer", (cb, zero))

    def handle(self, v, register, space=2):
        init, = self.need(v, HANDLE+"annotateHandle(i32 216, %dx.types.Handle ?, "
                         "%dx.types.ResourceProperties { i32 11, i32 0 })")
        if "createHandleFromHeap" in self.defs[init]:
            require(space == 2 and register in (0, 1, 2), "unexpected heap SRV")
            word, = self.need(init, HANDLE+"createHandleFromHeap(i32 218, i32 ?, i1 false, i1 false)")
            self.user_word(word, True, 6+register)
            domain = f"heap[cb0.word{6+register}]"
        else:
            self.need(init, HANDLE+"createHandleFromBinding(i32 217, %dx.types.ResBind "
                      + f"{{ i32 {register}, i32 {register}, i32 {space}, i8 0 }}, i32 {register}, i1 false)")
            domain = f"t{register},space{space}"
        if space == 2:
            self.consistent("indexed", domain.startswith("heap"))
        self.consistent(domain, v)
        return domain

    def counter(self, head, blocks):
        tails = self.pred[head] & blocks
        starts = self.pred[head] - blocks
        require(len(tails) == len(starts) == 1 and all(self.pred[b] <= blocks for b in blocks-{head}),
                "ambiguous loop entry or latch")
        tail, start = next(iter(tails)), next(iter(starts))
        require(len(self.g.succ[tail]) == 2 and self.g.succ[tail][1] == head
                and self.g.succ[tail][0] not in blocks, "wrong watchdog branch polarity")
        cond, = match(self.g.code[tail][-1][1], "br i1 ?, ")
        done, limit = self.need(cond, "or i1 ?, ?")
        watch_next, = self.need(limit, "icmp uge i32 ?, 256")
        next_i, _ = self.need(done, "icmp eq i32 ?, ?")
        require(next_i != watch_next, "aliased loop counters")
        for inc in (watch_next, next_i):
            i, = self.need(inc, "add i32 ?, 1")
            self.need(i, f"phi i32 [ 0, %{start} ], [ %{inc}, %{tail} ]")
            require(self.owners[i][0] == head and self.owners[inc][0] == tail, "misplaced counter")
        return i

    def shifted(self, address, shift, clamped):
        offset, bias = self.need(address, "add i32 ?, ?")
        part, = self.need(bias, "and i32 ?, 12")
        word, = self.need(part, f"lshr i32 ?, {shift}")
        self.consistent("bias", word)
        if clamped:
            offset, bound = self.need(offset, UMIN+"i32 ?, i32 ?)")
            self.need(bound, f"sub i32 2147483584, %{bias}")
        return offset

    def index(self, base, counter, source, displacement):
        # Prove selection of byte i%4 from the source DWORD. For i in 0..255
        # sign correction is zero, both width extractions are 8, and the
        # 31-mask leaves shift 0/8/16/24. No clamp can change an offset here.
        index, = self.need(base, "mul i32 ?, 60")
        if self.packed:
            if self.defs[index].startswith(UBFE):
                bits, data = self.need(index, UBFE+"i32 8, i32 ?, i32 ?)")
                self.consistent("byte selection", "ubfe8")
            else:
                shifted, = self.need(index, "and i32 ?, 255")
                data, bits = self.need(shifted, "lshr i32 ?, ?")
                self.consistent("byte selection", "lshr_and_255")
        else:
            value, mask = self.need(index, "and i32 ?, ?")
            data, bits = self.need(value, "lshr i32 ?, ?")
            cond, low = self.need(mask, "select i1 ?, i32 -1, i32 ?")
            big, = self.need(cond, "icmp uge i32 ?, 32")
            one, = self.need(low, "sub i32 ?, 1")
            small, = self.need(one, "shl i32 1, ?")
        descriptor, = self.need(bits, "and i32 ?, 31")
        scaled, = self.need(descriptor, "or i32 ?, 524288")
        rem, = self.need(scaled, "shl i32 ?, 3")
        if self.packed:
            self.need(rem, f"and i32 %{counter}, 3")
            adjusted = counter
        else:
            for width, n in [(big, 7), (small, 5)]:
                self.need(width, UBFE+f"i32 {n}, i32 16, i32 %{descriptor})")
            align, = self.need(rem, f"sub i32 %{counter}, ?")
            adjusted, = self.need(align, "and i32 ?, 536870908")
            correction, = self.need(adjusted, f"add i32 %{counter}, ?")
            sign, = self.need(correction, "lshr i32 ?, 30")
            self.need(sign, f"ashr i32 %{counter}, 31")
        field, = self.need(data, "bitcast float ? to i32")
        self.need(field, PART+f"%{source}, 0")
        handle, addr, lanes = raw(self.defs[source])
        require(lanes == (0,) and self.uses[source] == [field], "packed source mask or status use")
        domain = self.handle(handle, 2)
        root, inner = self.need(self.shifted(addr, 24, True), "add i32 ?, ?")
        high, = self.need(root, "mul i32 ?, 912")
        self.need(high, "lshr i32 ?, 16")
        self.consistent("source base", root)
        multiple, = self.need(inner, f"add i32 ?, {displacement}")
        self.need(multiple, f"and i32 %{adjusted}, -4")
        dense = self.registry["indexed"]
        for external in [root, self.registry["bias"]]:
            require(not self.loops[self.owners[external][0]], "changing address base or bias")
        self.user_word(self.registry["bias"], dense, 5 if dense else 18)
        return domain

    def hide(self, v, blocks):
        # Only remove the audited pure address computation. The remaining
        # instructions must still agree, including users of each exact field.
        if v not in self.hidden and self.owners[v][0] in blocks and not self.defs[v].startswith("phi "):
            self.hidden.add(v)
            for a in REF.findall(self.defs[v]):
                self.hide(int(a), blocks)

    def loop(self, head, base, spec):
        displacement, shift, expected = spec
        blocks = {b for b in self.order if head in self.loops[b]}
        require(head in blocks and all(self.loops[b] == {head} for b in blocks), "unknown loop nesting")
        counter = self.counter(head, blocks)
        loads = []
        for b, rows in self.g.code.items():
            if b not in blocks:
                continue
            for v, op, _ in rows:
                if wave.kind(op) == "rawBufferLoad":
                    require(v is not None, "unassigned read")
                    loads.append((b, v, *raw(op)))
                elif op.startswith("call "):
                    require(re.search(r"@dx\.op\.(?:unary|binary|tertiary)\.\w+\(i32 "
                                      r"(?:6|7|24|25|35|36|40|46|52),", op), "other loop call")
                else:
                    require(wave.arithmetic(op) or op.startswith(("phi ", "br ", "fdiv ", "extractvalue ")),
                            "unknown loop instruction")
        require(loads and loads[0][0] == head, "missing source read")
        source_domain = self.index(base, counter, loads[0][1], displacement)
        record = None
        fields, masks = defaultdict(Counter), defaultdict(list)
        extra = calls = 0
        for b, v, handle, addr, lanes in loads[1:]:
            block = self.order[b] - self.order[head]
            if self.defs[addr].startswith("add i32 148, "):
                require(expected == SHORT and block == 1 and lanes == (0,), "unexpected auxiliary read")
                self.handle(handle, 128, 1)
                s, = self.need(addr, "add i32 148, ?")
                low, = self.need(s, "shl i32 ?, 2")
                self.need(low, f"and i32 %{self.registry['bias']}, 3")
                extra += 1
                continue
            record = self.handle(handle, 1 if shift == 26 else 0)
            root = self.shifted(addr, shift, not self.packed)
            offset = 0 if root == base else self.need(root, f"add i32 %{base}, #")[0]
            expanded = record_fields(offset, lanes)
            require(self.packed or len(lanes) == 1, "reference is not scalar")
            uses = self.uses[v]
            seen = []
            for user in uses:
                lane, = self.need(user, PART+f"%{v}, #")
                require(self.owners[user][0] == b and lane in lanes, "non-local or inactive lane")
                seen.append(lane)
                self.fields[user] = f"field({self.order[b]},{record},{shift},{offset+4*lane})"
            require(sorted(seen) == list(lanes), "missing or duplicate extract")
            self.hide(v, blocks)
            fields[block].update(expanded)
            masks[block].append(sum(1 << i for i in lanes))
            calls += 1
        require(extra == int(expected == SHORT), "unexpected auxiliary read count")
        require(fields == {b: Counter(xs) for b, xs in expected.items()}, "unexpected per-block DWORD multiset")
        self.summary.append(dict(header=self.order[head], source=source_domain, source_offset=displacement,
                                 handle=record, shift=shift, calls=calls, masks=dict(masks),
                                 fields={b: sorted(c.elements()) for b, c in fields.items()}))

    def residue(self):
        names = {b: f"B{i}" for b, i in self.order.items()}
        names.update(self.fields)
        for v in self.defs:
            if v not in names and v not in self.hidden:
                names[v] = f"v{len(names)}"

        def rename(m):
            value = int(m[1])
            require(value in names, "address has an unverified use")
            return names[value]
        return [[REF.sub(rename, op) for v, op, _ in rows if v not in self.hidden and v not in self.fields]
                for rows in self.g.code.values()]

    def analyze(self):
        roots = [(b, v) for b, rows in self.g.code.items() for v, op, _ in rows
                 if re.fullmatch(r"mul i32 %\d+, 60", op) and self.loops[b]]
        require(len(roots) == len(set(b for b, _ in roots)) == 4, "expected four 60-byte loops")
        for pair, spec in zip(roots, LOOPS):
            self.loop(*pair, spec)
        edges = [[self.order[s] for s in self.g.succ[b]] for b in self.order]
        ops = Counter(wave.kind(op) for rows in self.g.code.values() for _, op, _ in rows)
        controls = {k: n for k, n in ops.items() if k.startswith(("wave", "sample")) or k in
                    ("br", "ret", "barrier", "setMeshOutputCounts", "emitIndices", "storeVertexOutput")}
        groups = [{k: val for k, val in loop.items() if k not in ("calls", "masks")} for loop in self.summary]
        return dict(blocks=len(edges), edges=sum(map(len, edges)), control=controls,
                    byte_selection=self.registry.get("byte selection", "signed_correction_and_width_mask"),
                    ssa_results=len(self.defs),
                    instructions=sum(ops.values()), pressure=wave.measure(self.g), raw_calls=ops["rawBufferLoad"],
                    record_calls=sum(s["calls"] for s in self.summary), record_dwords=len(self.fields),
                    loops=self.summary, control_sha256=stamp(edges), fields_sha256=stamp(groups),
                    residue_sha256=stamp(self.residue()))


def residual_changes(a, b):
    """Report other output changes separately, even for a successful address match."""
    inside = {a.order[t] for t, heads in a.loops.items()
              if any(a.order[h] == spec["header"] for h in heads for spec in a.summary)}
    rows = []
    for block, (before, after) in enumerate(zip(a.residue(), b.residue(), strict=True)):
        for instruction, (x, y) in enumerate(zip_longest(before, after)):
            if x != y:
                rows.append(dict(block=block, instruction=instruction, inside_target_loop=block in inside,
                                 before=wave.kind(x) if x else None, after=wave.kind(y) if y else None,
                                 before_sha256=stamp(x), after_sha256=stamp(y)))
    return dict(equal=not rows, changed_positions=len(rows), first_changes=rows[:16])


def compare(before, after):
    audits = []
    metadata = []
    for packed, text in enumerate((before, after)):
        require(len(re.findall(r"^define ", text, re.M)) == 1 and "; Mesh Shader" in text,
                "expected one disassembled mesh entry")
        audits.append(Audit(wave.parse(text), packed))
        prefix, body = text.split("define void @main() {", 1)
        metadata.append(stamp([prefix, body.split("\n}", 1)[1]]))
    require(metadata[0] == metadata[1], "changed SDK declarations, signatures or metadata")
    a, b = [audit.analyze() for audit in audits]
    for key in ("blocks", "edges", "control", "control_sha256", "fields_sha256", "record_dwords"):
        require(a[key] == b[key], f"{key} differs")
    require(a["raw_calls"]-a["record_calls"] == b["raw_calls"]-b["record_calls"], "extra unrelated raw calls")
    delta = residual_changes(*audits)
    return dict(before=a, after=b, field_multisets_equal=True, metadata_sha256=metadata[0], residual=delta,
                scope="Static DXIL address and SSA comparison only. No dynamic or hardware inference.")


def audit(folder, dxc):
    files = [folder/f"{STEM}.{suffix}.dxil" for suffix in ("base", "packed")]
    texts, hashes = [], []
    for path in files:
        require(0 < path.stat().st_size <= wave.MAX_BYTES, "unexpected DXIL size")
        hashes.append(sha256(path.read_bytes()).hexdigest())
        text = subprocess.run([str(dxc), "-dumpbin", str(path)], check=True, capture_output=True,
                              timeout=20, text=True).stdout
        require(sha256(path.read_bytes()).hexdigest() == hashes[-1], "file changed during disassembly")
        texts.append(text)
    report = compare(*texts)
    for k, h in zip(("before", "after"), hashes):
        report[k]["dxil_sha256"] = h
    return dict(folder=str(folder), **report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path, nargs="+")
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    args = parser.parse_args()
    try:
        require(args.dxc and args.dxc.is_file(), "supply the SDK dxc path")
        result = dict(dxc_sha256=sha256(args.dxc.read_bytes()).hexdigest(),
                      pairs=[audit(folder, args.dxc) for folder in args.folder])
        print(json.dumps(result, indent=2))
        if not all(pair["residual"]["equal"] for pair in result["pairs"]):
            raise SystemExit("Other instructions changed after normalizing the audited record reads")
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
