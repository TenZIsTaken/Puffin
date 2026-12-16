"""Independent, static SDK-disassembly proof for the 1cd9 pixel filter.

Use the unchanged pilot DXIL and its archived listing as the reference.
Check both copies in that reference before comparing a candidate. Numbering
may change. Unrelated instructions, operand order, effects, metadata and
block order may not. No shader code is compiled or executed.
"""

import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import subprocess


ENTRY = "define void @main() {"
REF = re.compile(r"%(\d+)\b")
LABEL = re.compile(r"; <label>:(\d+)\s*; preds = (%\d+(?:, %\d+)*)")
PAIR = re.compile(r"\[ ([^\], ]+), %(\d+) \]")
PHI = re.compile(r"phi (i\d+|float) (\[ [^\], ]+, %\d+ \](?:, \[ [^\], ]+, %\d+ \])*)")
BR = re.compile(r"br i1 %(\d+), label %(\d+), label %(\d+)")
JUMP = re.compile(r"br label %(\d+)")
LIMIT = 4 << 20
# Relative successors in the two consecutive diamonds. Labels are not
# trusted to identify the region. Find its unique topology in the CFG.
SHAPE = ((5, 1), (3, 2), (4,), (4,), (6,), (6,), (12, 7),
         (11, 8), (10, 9), (13,), (13,), (13,), (13,))
CUT = frozenset((*range(1, 8), 12))
READS = {"textureLoad.f32": 66, "rawBufferLoad.f32": 139,
         "cbufferLoadLegacy.i32": 59, "sampleLevel.f32": 62}
EXPECTED = Counter({"textureLoad.f32": 4, "rawBufferLoad.f32": 3,
                    "cbufferLoadLegacy.i32": 4, "sampleLevel.f32": 3})
PURE = {"unary.f32": {6, 7, 21, 22, 23}, "binary.f32": {35}, "binary.i32": {40},
        "tertiary.f32": {46}, "createHandleFromBinding": {217}, "annotateHandle": {216}}
MATH = {"fmul", "extractvalue", "fcmp", "select", "fadd", "bitcast", "and", "fsub",
        "fdiv", "add", "uitofp", "fptoui", "or", "xor", "shl"}
CAST = re.compile(r"bitcast float %\d+ to i32")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(obj):
    return sha256(json.dumps(obj, separators=(",", ":")).encode()).hexdigest()


def refs(op):
    return list(map(int, REF.findall(op)))


def phi(op):
    match = PHI.fullmatch(op)
    require(match, "unsupported phi operands")
    return match[1], [(int(block), arg) for arg, block in PAIR.findall(match[2])]


def phi_at(row, pred, ty):
    actual, pairs = phi(row[1])
    require(ty == actual and pred in dict(pairs), "incorrect value or type on merge edge")
    return dict(pairs)[pred]


def operand(arg):
    require(re.fullmatch(r"%\d+", arg), "expected a defined merge value")
    return int(arg[1:])


def successors(op):
    if match := BR.fullmatch(op):
        require(match[2] != match[3], "duplicate branch edge")
        return [int(match[2]), int(match[3])]
    if match := JUMP.fullmatch(op):
        return [int(match[1])]
    require(op == "ret void", "unsupported or missing terminator")
    return []


class Listing:
    """Narrow parser for one SDK pixel listing. Validate every edge and use."""

    def __init__(self, text):
        require(len(text) <= LIMIT and text.count(ENTRY) == len(re.findall(r"^define ", text, re.M)) == 1,
                "expected one shader body")
        prefix, body = text.split(ENTRY)
        require("; Pixel Shader\n" in prefix and body.startswith("\n") and "\n}\n" in body,
                "expected pixel main")
        body, suffix = body.split("\n}\n", 1)
        self.metadata = prefix, suffix
        self.blocks = {0: []}
        self.defs = {}
        listed = {0: []}
        b = 0
        for line in body.splitlines():
            if not line.strip():
                continue
            if label := LABEL.fullmatch(line):
                b = int(label[1])
                require(len(self.blocks) < 512 and b not in self.blocks, "bad block label")
                self.blocks[b], listed[b] = [], refs(label[2])
                continue
            op = line.split(";", 1)[0].strip()
            require(op and len(op) < 8192 and '"' not in op, "unsupported body line")
            v = None
            if assignment := re.fullmatch(r"%(\d+) = (.+)", op):
                v, op = int(assignment[1]), assignment[2]
                require(v not in self.defs and len(self.defs) < 20000, "duplicate or excessive SSA definitions")
                self.defs[v] = b, len(self.blocks[b]), op
            require(not self.blocks[b] or not self.blocks[b][-1][1].startswith(("br ", "ret ")),
                    "instruction after terminator")
            self.blocks[b].append((v, op))
        require(not self.defs.keys() & self.blocks.keys() and all(self.blocks.values()), "bad block/SSA identity")
        self.labels = list(self.blocks)
        self.succ = {b: successors(rows[-1][1]) for b, rows in self.blocks.items()}
        self.pred = {b: set() for b in self.blocks}
        seen, stack = set(), [0]
        while stack:
            b = stack.pop()
            if b in seen:
                continue
            seen.add(b)
            for t in self.succ[b]:
                require(t in self.pred, "missing successor")
                self.pred[t].add(b)
                stack.append(t)
        require(seen == self.blocks.keys() and not self.pred[0], "unreachable block or entry cycle")
        for b in self.blocks:
            require(sorted(listed[b]) == sorted(self.pred[b]), "incorrect listed predecessors")
        self.check_ssa()

    def check_ssa(self):
        dom = {b: set(self.blocks) for b in self.blocks}
        dom[0] = {0}
        changed = True
        while changed:
            changed = False
            for b in self.labels[1:]:
                d = {b} | set.intersection(*(dom[p] for p in self.pred[b]))
                if d != dom[b]:
                    dom[b], changed = d, True

        def available(v, block, i):
            require(v in self.defs, "unknown SSA use")
            owner, at, _ = self.defs[v]
            require(owner in dom[block] and (owner != block or at < i), "non-dominating SSA use")

        for b, rows in self.blocks.items():
            leading = True
            for i, (v, op) in enumerate(rows):
                if op.startswith("phi "):
                    require(leading and v is not None, "misplaced phi")
                    _, pairs = phi(op)
                    require(sorted(p for p, _ in pairs) == sorted(self.pred[b]), "incomplete phi edges")
                    for p, arg in pairs:
                        if "%" in arg:
                            available(operand(arg), p, len(self.blocks[p]))
                    continue
                leading = False
                if i == len(rows) - 1:
                    require(v is None, "assigned terminator")
                    if match := BR.fullmatch(op):
                        available(int(match[1]), b, i)
                else:
                    for arg in refs(op):
                        available(arg, b, i)

    def info(self):
        return dict(blocks=len(self.blocks), operations=sum(map(len, self.blocks.values())),
                    assignments=len(self.defs), metadata_sha256=digest(self.metadata),
                    body_sha256=digest(list(self.blocks.items())))


def locate(g):
    found = []
    for i in range(len(g.labels) - 13):
        region = g.labels[i:i + 14]
        if all(g.succ[b] == [region[n] for n in edges] for b, edges in zip(region, SHAPE)):
            found.append(region)
    require(len(found) == 1, "expected one spatial-filter region")
    r = found[0]
    require(len(g.succ[r[13]]) == 1 and g.succ[r[13]][0] not in r, "unexpected exit")
    require(all(g.pred[b] <= set(r) for b in r[1:]), "external control-flow entry into filter")
    require(not g.pred[r[0]].intersection(r), "cycle into filter header")
    return r


def predicate(rows):
    match = BR.fullmatch(rows[-1][1])
    require(match, "missing branch predicate")
    return int(match[1])


def guards(g, r):
    # A takes the first filter. Only !A reaches the second test.
    h, bridge, test = (g.blocks[r[n]] for n in (0, 6, 7))
    a, na, nb = predicate(bridge), predicate(h), predicate(test)
    require(h[-2] == (na, f"xor i1 %{a}, true"), "first branch is not the exact complement")
    require(len(test) == 9, "unexpected moved predicate length")
    values = [v for v, _ in test[:-1]]
    require(None not in values and values[-1] == nb, "missing moved boolean value")
    for v, op in test[:4]:
        require(re.fullmatch(r"fcmp olt float 0\.000000e\+00, %\d+", op)
                and g.defs[refs(op)[0]][0] == r[0], "unsafe hoisted comparison")
    acc = values[0]
    for index, other in enumerate(values[1:4], start=4):
        require(test[index][1] == f"or i1 %{other}, %{acc}", "changed boolean reduction")
        acc = values[index]
    require(test[-2][1] == f"xor i1 %{acc}, true", "wrong second predicate")
    return na, nb


def read_kind(op):
    """Allow only lane-local math and the four observed read families."""
    if op.split()[0] in MATH:
        require("@" not in op, "unexpected call in arithmetic")
        return None
    call = re.fullmatch(r"call [^ ]+ @dx\.op\.([\w.]+)\(i32 (\d+), [^@()]+\)", op)
    require(call, "unexpected effect in filter")
    name, opcode = call[1], int(call[2])
    if READS.get(name) == opcode:
        return name
    require(opcode in PURE.get(name, ()), "unapproved intrinsic in filter")
    return None


def twins(g, r, skips):
    """Intern DAG nodes exactly, with ordered read identities and frozen leaves.

    The original copies have different schedules. Structural equality here
    compares the complete instruction string with every input replaced by
    its exact producer identity. No commutation or algebra is permitted.
    """
    interner, tokens = {}, {}
    blocks, traces, conditions = {}, [], []
    for start in (1, 8):
        trace = []
        for pos in (start, start + 1, start + 2):
            rows = g.blocks[r[pos]]
            counts = Counter()
            for v, op in rows[:-1]:
                require(v is not None, "effect without an SSA result in filter")
                kind = read_kind(op)
                args = []
                for value in refs(op):
                    if value in skips:
                        require(start == 8, "first filter depends on a later merge")
                        value = skips[value]
                    if value in tokens:
                        require(g.defs[value][0] in r[start:start + 3], "value from opposite filter")
                        args.append(("node", tokens[value]))
                    else:
                        require(g.defs[value][0] not in r[1:], "unaccounted filter operand")
                        args.append(("leaf", value))
                key = (REF.sub("%", op), tuple(args), len(trace) if kind else None)
                token = interner.setdefault(key, len(interner))
                tokens[v] = token
                counts[token] += 1
                if kind:
                    trace.append((pos - start, kind, token))
            blocks[pos] = counts
        require(predicate(g.blocks[r[start]]) in tokens, "missing local nested predicate")
        conditions.append(tokens[predicate(g.blocks[r[start]])])
        traces.append(trace)
    require(conditions[0] == conditions[1], "different nested predicate")
    require(traces[0] == traces[1] and Counter(k for _, k, _ in traces[0]) == EXPECTED,
            "changed read, handle, operands or order")
    casts = {tokens[v] for pos in (2, 3) for v, op in g.blocks[r[pos]][:-1] if CAST.fullmatch(op)}
    for pos, excess in ((1, 0), (2, 2), (3, 2)):
        a, b = blocks[pos], blocks[pos + 7]
        diff = a - b
        require(not b - a and sum(diff.values()) == excess and diff.keys() <= casts,
                "unexplained arithmetic or effect difference between copies")
    return tokens, traces[0]


def prove_source(g, r):
    rows = [g.blocks[b] for b in r]
    for i in (5, 11, 12):
        require(len(rows[i]) == 1, "nonempty skip or bridge")
    require(len(rows[4]) == 15 and all(op.startswith("phi ") for _, op in rows[4][:10])
            and all(CAST.fullmatch(op) for _, op in rows[4][10:-1]), "unexpected first merge")
    require(len(rows[6]) == 15 and len(rows[13]) == 3, "unexpected bridge or final merge")
    na, nb = guards(g, r)
    skips = {}
    for v, op in rows[6][:-1]:
        ty, _ = phi(op)
        require(ty in ("i32", "float"), "unexpected bridge type")
        skips[v] = operand(phi_at((v, op), r[5], ty))
    tokens, trace = twins(g, r, skips)
    # On A, walk each exit value back through both old merges. Its two
    # nested paths must equal the corresponding output of the other copy.
    for row, ty, fallback in zip(rows[13][:-1], ("float", "i32"), ("0.000000e+00", "0"), strict=True):
        require(phi_at(row, r[11], ty) == fallback, "unexpected no-filter value")
        prev = row
        for block, edge in ((6, 12), (4, 4)):
            v = operand(phi_at(prev, r[edge], ty))
            require(g.defs[v][0] == r[block], "wrong merge provenance")
            prev = v, g.defs[v][2]
        for index in (2, 3):
            first = operand(phi_at(prev, r[index], ty))
            second = operand(phi_at(row, r[index + 7], ty))
            require(first in tokens and tokens[first] == tokens.get(second), "nested exit values disagree")
    return skips, na, nb, trace


def project(g, r, skips, na, nb):
    """Required post-image in the source namespace, before SSA renumbering."""
    result = {}
    combine = max(*g.blocks, *g.defs) + 1
    for b, rows in g.blocks.items():
        if b in r and r.index(b) in CUT:
            continue
        if b == r[0]:
            # True skips both filters only when !A and !B. A select is
            # important here because !B was not evaluated on the A path.
            rows = rows[:-1] + g.blocks[r[7]][:-1] + [
                (combine, f"select i1 %{na}, i1 %{nb}, i1 %{na}"),
                (None, f"br i1 %{combine}, label %{r[11]}, label %{r[8]}"),
            ]
        elif b == r[13]:
            merges = []
            for v, op in rows[:-1]:
                ty, pairs = phi(op)
                args = ", ".join(f"[ {value}, %{edge} ]" for edge, value in pairs if edge != r[12])
                merges.append((v, f"phi {ty} {args}"))
            rows = merges + rows[-1:]
        if b in (r[8], r[9], r[10], r[13]):
            def resolve(match):
                old = int(match[1])
                return f"%{skips.get(old, old)}"
            rows = [(v, REF.sub(resolve, op)) for v, op in rows]
        result[b] = rows
    return result


def compare(before, after):
    a, b = Listing(before), Listing(after)
    require(a.metadata == b.metadata, "changed declarations, shader interface or metadata")
    r = locate(a)
    skips, na, nb, trace = prove_source(a, r)
    expected = project(a, r, skips, na, nb)
    require(len(b.blocks) == len(expected), "unexpected block count")
    # Bind labels and all surviving definitions before checking uses. This
    # includes loop back edges, phi inputs and all operands of every call.
    mapping = dict(zip(b.labels, expected, strict=True))
    check = []
    for old, new in zip(expected, b.blocks, strict=True):
        block = a.labels.index(old)
        x, y = expected[old], b.blocks[new]
        require(len(x) == len(y), f"unexpected statement count in source block {block}")
        for i, ((v, op), (w, actual)) in enumerate(zip(x, y, strict=True)):
            require((v is None) == (w is None), f"assignment changed in source block {block}")
            if w is not None:
                mapping[w] = v
            check.append((block, i, op, actual))
    for block, i, op, actual in check:
        normalized = REF.sub(lambda m: f"%{mapping[int(m[1])]}", actual)
        require(op == normalized, f"changed instruction or operand in source block {block} at row {i}")
    # The strict projection proves the shared code is just the second
    # copy, including its branch direction. Enumerate paths, distinguishing
    # a skipped inner test from a false one. Static deletions do not reduce
    # the per-lane read count on any of these paths.
    paths = {}
    for arm in ("A", "not_A_and_B"):
        for inner, edge in (("true", 2), ("false", 1)):
            kinds = [kind for pos, kind, _ in trace if pos in (0, edge)]
            paths[f"{arm}_nested_{inner}"] = kinds
    paths["not_A_and_not_B"] = []
    x, y = a.info(), b.info()
    return dict(before=x, after=y, root=a.labels.index(r[0]),
                removed_operations=x["operations"] - y["operations"], removed_static_reads=len(trace),
                removed_by_kind=dict(Counter(k for _, k, _ in trace)), checked_exit_paths=len(paths),
                filter_read_sites_by_path={key: len(value) for key, value in paths.items()},
                hoisted_boolean_ops=8,
                projected_body_sha256=digest(list(expected.items())))


TARGET = "25ebc92075b62822.1cd9bc634417a981.8"


def file_hash(path):
    require(path.is_file() and 0 < path.stat().st_size <= LIMIT, "invalid shader or listing size")
    return sha256(path.read_bytes()).hexdigest()


def inventory(folder):
    files = {p.name: file_hash(p) for p in folder.glob("*.dxil")}
    groups = {}
    for name in files:
        m = re.fullmatch(r"([0-9a-f]{16}\.[0-9a-f]{16}\.\d+)\.(base|shifted|ms|vs)\.dxil", name)
        require(m, "unknown DXIL filename")
        groups.setdefault(m[1], set()).add(m[2])
    require(len(files) == 33 and len(groups) == 11 and TARGET in groups
            and all(k in ({"base", "shifted", "vs"}, {"base", "shifted", "ms"}) for k in groups.values()),
            "incomplete pilot archive")
    return files


def audit(before, after, base_listing, dxc):
    x, y = inventory(before), inventory(after)
    require(x.keys() == y.keys(), "archive membership changed")
    changed = {name for name in x if x[name] != y[name]}
    require(changed == {TARGET + "." + k + ".dxil" for k in ("base", "shifted")},
            "expected exactly the two 1cd9 binaries to change")
    reference = file_hash(base_listing)
    text = base_listing.read_text(encoding="utf-8")
    sdk = sha256(dxc.read_bytes()).hexdigest()
    pairs = {}
    for version in ("base", "shifted"):
        name = f"{TARGET}.{version}.dxil"
        control, candidate = (
            subprocess.run([str(dxc), "-dumpbin", str(folder / name)], check=True,
                           capture_output=True, text=True, timeout=20).stdout for folder in (before, after)
        )
        if version == "base":
            require(control == text, "SDK control differs from archived pixel study")
        proof = compare(control, candidate)
        require(proof["root"] == 52 and proof["before"]["blocks"] == 193
                and proof["before"]["operations"] == 5112 + int(version == "shifted")
                and proof["removed_operations"] == 270, "unexpected pilot shape")
        proof["before"]["dxil_sha256"] = x[name]
        proof["after"]["dxil_sha256"] = y[name]
        pairs[version] = proof
    require(inventory(before) == x and inventory(after) == y and file_hash(base_listing) == reference
            and sha256(dxc.read_bytes()).hexdigest() == sdk, "inputs changed during audit")
    unchanged = sorted((name, x[name]) for name in x if name not in changed)
    return dict(pairs=pairs, unchanged_binaries=len(unchanged), unchanged_sha256=digest(unchanged),
                sdk_sha256=sdk, reference_sha256=reference,
                scope="Static SDK disassembly only. Per-lane read paths agree. No GPU timing, "
                      "wave scheduling, visual result or residency is inferred.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--base-listing", type=Path, required=True)
    parser.add_argument("--dxc", type=Path, default=shutil.which("dxc"))
    args = parser.parse_args()
    try:
        require(args.dxc and args.dxc.is_file(), "supply an SDK dxc executable")
        print(json.dumps(audit(args.before, args.after, args.base_listing, args.dxc), indent=2))
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
