"""Compare SDK listings of 4d13 and adc5 before and after LARP_TABLE_FORWARD.

Supply two private folders of *.packed.dxil files from otherwise identical
settings. Supports the observed dense, dynamically indexed b0 mesh ABI only.
Every retained statement must stay in place. The only deletions permitted are
redundant scalar t252 loads, their component extracts and dead address helpers.
No shader is compiled or dispatched. Counts are static instruction sites.
"""

import argparse
from collections import defaultdict
from dataclasses import dataclass
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_wave_work as wave


STAGES = ("4d13d75c51c8ffca", "adc5c689b0552cc2")
REF = re.compile(r"%(\d+)\b")
HANDLE = "call %dx.types.Handle @dx.op."
CB = "call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle "
CB_EXTRACT = "extractvalue %dx.types.CBufRet.i32 "
TABLE = (HANDLE + "createHandleFromBinding(i32 217, %dx.types.ResBind "
         "{ i32 252, i32 252, i32 1, i8 0 }, i32 252, i1 false)")
LOAD = ("call %dx.types.ResRet.i32 @dx.op.rawBufferLoad.i32(i32 139, "
        "%dx.types.Handle ?, i32 ?, i32 undef, i8 #, i32 4)")
EXTRACT = "extractvalue %dx.types.ResRet.i32 "


def require(ok, message):
    if not ok:
        raise ValueError(message)


def stamp(rows):
    return sha256(json.dumps(rows, separators=(",", ":")).encode()).hexdigest()


@dataclass(frozen=True)
class Read:
    handle: int
    source: int
    component: int
    displacement: int
    mask: int


class Listing:
    def __init__(self, text):
        require("; Mesh Shader" in text and len(re.findall(r"^define ", text, re.M)) == 1
                and text.count("define void @main() {") == 1, "expected one mesh entry")
        prefix, rest = text.split("define void @main() {")
        body, suffix = rest.split("\n}", 1)
        self.metadata = (prefix, suffix)
        # wave.parse stores target labels separately. Reject any text that
        # could otherwise be lost after the first 'label' of a terminator.
        for line in body.splitlines():
            op = line.split(";", 1)[0].strip()
            if op.startswith(("br ", "ret ")):
                require(re.fullmatch(r"ret void|br (?:label %\d+|i1 %\d+, label %\d+, label %\d+)", op),
                        "unsupported terminator")
        self.g = wave.parse(text)
        self.blocks = {b: n for n, b in enumerate(self.g.code)}
        self.edges = [[self.blocks[t] for t in targets] for targets in self.g.succ.values()]
        self.ops, self.owner = {}, {}
        self.users = defaultdict(set)
        self.check_ssa()
        self.loads, self.extracts, self.helpers = {}, {}, set()
        self.tables()
        # Stable source identities and positions between untouched statements.
        # No two equivalent-looking source extracts may be interchanged.
        self.anchor = {}
        optional = self.helpers | set(self.extracts) | set(self.extracts.values())
        for b, rows in self.g.code.items():
            position = 0
            for v, _, _ in rows:
                if v is not None:
                    self.anchor[v] = (self.blocks[b], position)
                if v not in optional:
                    position += 1

    def check_ssa(self):
        pred = defaultdict(set)
        seen, queue = set(), [0]
        while queue:
            b = queue.pop()
            if b not in seen:
                seen.add(b)
                for t in self.g.succ[b]:
                    pred[t].add(b)
                    queue.append(t)
        require(seen == set(self.blocks) and not pred[0], "unreachable block or cycle at entry")
        self.dom, _, _ = self.g.regions()
        for b, rows in self.g.code.items():
            for j, (v, op, _) in enumerate(rows):
                if v is not None:
                    require(v not in self.ops and v not in self.blocks, "duplicate SSA or block")
                    self.ops[v], self.owner[v] = op, (b, j)
        for b, rows in self.g.code.items():
            for j, (v, op, args) in enumerate(rows):
                if op.startswith("phi "):
                    pairs = re.findall(r"\[ ([^,]+), %(\d+) \]", op)
                    require(len(pairs) == len(pred[b]) and {int(p) for _, p in pairs} == pred[b],
                            "incomplete phi predecessor set")
                    for val, p in pairs:
                        if val.startswith("%"):
                            arg = int(val[1:])
                            require(arg in self.owner and self.owner[arg][0] in self.dom[int(p)],
                                    "definition unavailable on phi edge")
                            self.users[arg].add(v)
                for arg in args:
                    require(arg in self.ops and self.dominates(arg, (b, j)), "non-dominating SSA operand")
                    self.users[arg].add(v)

    def dominates(self, v, at):
        b, j = self.owner[v]
        return j < at[1] if b == at[0] else b in self.dom[at[0]]

    def need(self, v, template):
        pattern = re.escape(template).replace(r"\?", r"%(\d+)").replace(r"\#", r"(\d+)")
        match = re.fullmatch(pattern, self.ops.get(v, ""))
        require(match, "unexpected t252 binding, address or operand")
        return tuple(map(int, match.groups()))

    def tables(self):
        bindings = [v for v, op in self.ops.items() if op == TABLE]
        require(len(bindings) == 1, "expected singleton t252 in space 1")
        bind, = bindings
        require(len(self.users[bind]) == 1, "unexpected raw handle use")
        handle, = self.users[bind]
        self.need(handle, HANDLE + f"annotateHandle(i32 216, %dx.types.Handle %{bind}, "
                  "%dx.types.ResourceProperties { i32 11, i32 0 })")
        abi = set()
        for v in self.ops:
            if v not in self.users[handle]:
                continue
            h, address, mask = self.need(v, LOAD)
            require(h == handle and mask in (1, 3, 7, 15), "unknown table mask or handle")
            helpers = {address}
            offset = 0
            if self.ops[address].startswith("add "):
                address, offset = self.need(address, "add i32 ?, #")
                require(0 < offset < 1 << 28 and offset % 4 == 0, "unaligned table offset")
            shr, = self.need(address, "shl i32 ?, 2")
            source, = self.need(shr, "lshr i32 ?, 5")
            # Both stages source table bases from b0 row zero. It must
            # still be addressed through USER_ZERO, even after folding +0.
            row, component = self.need(source, CB_EXTRACT + "?, #")
            require(component < 3, "unknown b0 table component")
            cb, zero = self.need(row, CB + "?, i32 ?)")
            zero_buf, = self.need(zero, CB_EXTRACT + "?, 0")
            self.need(zero_buf, CB + f"%{cb}, i32 1)")
            init, size = self.need(cb, HANDLE + "annotateHandle(i32 216, %dx.types.Handle ?, "
                                   "%dx.types.ResourceProperties { i32 13, i32 # })")
            self.need(init, HANDLE + "createHandleFromBinding(i32 217, %dx.types.ResBind "
                      "{ i32 0, i32 0, i32 0, i8 2 }, i32 0, i1 false)")
            abi.add((cb, zero, size))
            require(size in (32, 48), "unknown b0 size")
            self.loads[v] = Read(handle, source, component, offset, mask)
            lanes = []
            for part in self.users[v]:
                lane, = self.need(part, EXTRACT + f"%{v}, #")
                lanes.append(lane)
                require(lane < mask.bit_length(), "status or inactive lane")
                if mask == 1:
                    require(self.users[part], "unused scalar result")
                    self.extracts[v] = part
                    self.helpers.update(helpers | {address, shr})
            require(lanes and (mask != 1 or lanes == [0]), "unexpected scalar extraction")
        require(len(abi) == 1 and None not in self.users[handle], "ambiguous table ABI")
        self.cb_size = next(iter(abi))[2]

    def event(self, v):
        read = self.loads[v]
        return (self.anchor[v], self.anchor[self.extracts[v]], self.anchor[read.handle],
                self.anchor[read.source], read.component, read.displacement)

    def report(self):
        prior = defaultdict(list)
        opportunities = 0
        for v, key in self.loads.items():
            if key.mask == 1:
                opportunities += any(self.dominates(p, self.owner[v]) for p in prior[key])
                prior[key].append(self.extracts[v])
        return dict(blocks=len(self.blocks), ssa=len(self.ops), cb_bytes=self.cb_size,
                    t252_reads=len(self.loads), scalar=len(self.extracts), keys=len(set(self.loads.values())),
                    dominated_scalar_sites=opportunities, pressure=wave.measure(self.g))


def deletions(a, b):
    """Match scalar sites in order, anchored to the surrounding code.

    This only proposes deletions. Exact instruction and operand matching
    below must prove the correspondence, including all shared address uses.
    """
    survivors = iter(b.extracts)
    current = next(survivors, None)
    deleted = set()
    for v, part in a.extracts.items():
        if current is not None and a.event(v) == b.event(current):
            current = next(survivors, None)
        else:
            deleted.update((v, part))
    require(current is None, "added, moved or changed table access")
    # At most three address operations (shift, shift, optional add).
    # Listing order alone need not order definitions across blocks.
    for _ in range(3):
        dead = {v for v in a.helpers - deleted if a.users[v] <= deleted}
        if not dead:
            break
        deleted.update(dead)
    return deleted


def compare(before, after):
    a, b = Listing(before), Listing(after)
    require(a.metadata == b.metadata, "changed SDK declarations, signatures or metadata")
    require(a.edges == b.edges, "changed control flow")
    deleted = deletions(a, b)
    # Candidate references are translated back to their original IDs, even
    # for loop-carried phi operands that occur before the new definition.
    mapping = dict(zip(b.blocks, a.blocks, strict=True))
    rows = []
    for block, (left, right) in enumerate(zip(a.g.code.values(), b.g.code.values(), strict=True)):
        kept = [row for row in left if row[0] not in deleted]
        require(len(kept) == len(right), f"unexpected instruction count in block {block}")
        for i, ((old, x, _), (new, y, _)) in enumerate(zip(kept, right, strict=True)):
            require((old is None) == (new is None), f"assignment changed in block {block}")
            if new is not None:
                mapping[new] = old
            rows.append((block, i, old, x, y))
    loads = {part: load for load, part in a.extracts.items()}
    donors = {}
    for block, i, _, x, y in rows:
        where = f"block {block}, retained statement {i}"
        require(REF.sub("%", x) == REF.sub("%", y), f"changed operation at {where}")
        for left, right in zip(REF.findall(x), REF.findall(y), strict=True):
            old, kept = int(left), mapping[int(right)]
            if old == kept:
                continue
            require(old in deleted and old in loads and kept in loads, f"unaccounted edit at {where}")
            read, donor = loads[old], loads[kept]
            require(a.loads[read] == a.loads[donor], f"different t252 source at {where}")
            require(a.dominates(kept, a.owner[read]), f"donor does not dominate removed read at {where}")
            require(donors.setdefault(read, donor) == donor, f"multiple donors at {where}")
    require(set(donors) == deleted.intersection(a.extracts), "unaccounted removed result")
    sites = []
    for read, donor in sorted(donors.items()):
        key = a.loads[read]
        sites.append(dict(removed=[a.blocks[a.owner[read][0]], a.owner[read][1]],
                          donor=[a.blocks[a.owner[donor][0]], a.owner[donor][1]],
                          b0_component=key.component, byte_offset=key.displacement))
    return dict(before=a.report(), after=b.report(), removed=len(donors), replacements=sites,
                dead_address_ops=len(deleted & a.helpers), metadata_sha256=stamp(a.metadata),
                edges_sha256=stamp(a.edges), retained_sha256=stamp([row[:4] for row in rows]))


def audit(before, after, dxc, suffix):
    stages = {}
    for stage in STAGES:
        texts, hashes = [], []
        for folder in (before, after):
            path = folder / f"{stage}.{suffix}.dxil"
            require(0 < path.stat().st_size <= wave.MAX_BYTES, "unexpected DXIL size")
            hashes.append(sha256(path.read_bytes()).hexdigest())
            texts.append(subprocess.run([str(dxc), "-dumpbin", str(path)], check=True,
                                        timeout=20, capture_output=True, text=True).stdout)
            require(sha256(path.read_bytes()).hexdigest() == hashes[-1], "DXIL changed during disassembly")
        try:
            result = compare(*texts)
        except ValueError as exc:
            raise ValueError(f"{stage}: {exc}") from exc
        for key, digest in zip(("before", "after"), hashes):
            result[key]["dxil_sha256"] = digest
        stages[stage] = result
    return dict(stages=stages, dxc_sha256=sha256(dxc.read_bytes()).hexdigest(),
                scope="Static SDK disassembly only. Positions are zero-based block and instruction ordinals.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    parser.add_argument("--suffix", choices=("packed", "base"), default="packed")
    parser.add_argument("--allow-identity", action="store_true", help="permit zero replacements for control checks")
    args = parser.parse_args()
    try:
        require(args.dxc and args.dxc.is_file(), "supply the SDK dxc path")
        result = audit(args.before, args.after, args.dxc, args.suffix)
        print(json.dumps(result, indent=2))
        require(args.allow_identity or any(s["removed"] for s in result["stages"].values()),
                "no table reads were replaced")
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
