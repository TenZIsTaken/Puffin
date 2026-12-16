"""Check LARP_RECORD_REUSE archives against the frozen observed-01/loops-01.

Run with the lab's Python and blake3, e.g.
python -IB scripts/translation_record_reuse.py OBSERVED TRIAL --mode loop --out NEW.json

The retained extracts are witnesses. Match them in program order, recover
the old loads now sharing a tuple, independently check the control program
on every relevant CFG path, then compare the full expected post-DCE trace.
No driver or shader compiler is invoked. This trusts the input SDK receipts
and the usual defined-access SRV contract. It cannot prove runtime absence
of external writes, invocation counts, physical register use or performance.
"""
import argparse
from collections import defaultdict
from dataclasses import replace
from hashlib import sha256
from itertools import permutations
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_hot_tables as hot
from translation_mesh_link_audit import require
from translation_mesh_projection import literal, words
from translation_pixel_projection import ANNOTATE, BIND, CB, HEAP, RAW, num


CONTROL = "a4e84475453a2b647a572ca0b0d1a22b0fd2ec54cfa3d98db1b4a5ac1066a704"
PILOT = "5cf00dc39042edaf.base"
MAX_PATH = 256
MAX_SITES = 512
MODES = ("loop", "all", "reduce")
READS = (RAW + "f32", RAW + "i32")
FMAD = "dx.op.tertiary.f32"

# Any unknown operation cuts the interval, even if it returns a value.
# These witnesses are transparent to SRV contents, never candidates for
# movement, duplication or DCE just because they appear in this list.
TRANSPARENT = {
    "term", "phi", "extract", "binary", "select", "cast", "compare", "gep",
    BIND, HEAP, ANNOTATE, CB, *READS,
} | {"dx.op." + suffix for suffix in (
    "binary.f32", "binary.i32", "binaryWithTwoOuts.i32", "tertiary.f32",
    "tertiary.i32", "unary.f32", "unaryBits.i32", "legacyF16ToF32",
    "textureLoad.f32", "textureLoad.i32", "bufferLoad.f32", "getDimensions",
    "sampleLevel.f32", "sampleCmpLevelZero.f32", "waveReadLaneFirst.i32",
    "waveReadLaneAt.i32", "waveAnyTrue", "waveActiveBallot", "waveGetLaneIndex",
    "waveActiveOp.f32", "quadOp.i32", "groupId.i32", "flattenedThreadIdInGroup.i32",
)}


def structural(op):
    # No operand sorting, FP flags, cross-phi equivalence or bitcast removal.
    # The SDK validates the integer argument types of the original address.
    if op.name == "binary":
        return op.traits in ((0,), (1,), (2,), (7,), (8,), (10,), (11,), (12,))
    if op.name == "extract":
        return op.traits in ((0,), (1,), (2,), (3,))
    return op.name in (CB, "dx.op.binary.i32", "dx.op.unaryBits.i32")


class Control:
    def __init__(self, ops):
        self.ops = ops
        self.defs, self.body, self.users = {}, defaultdict(list), defaultdict(list)
        self.position, self.pred, edges = {}, defaultdict(set), {}
        for op in ops:
            b = op.block
            require(b not in edges, "operation after terminator")
            if op.result is not None:
                require(op.result not in self.defs, "duplicate SSA value")
                self.defs[op.result] = op
                self.position[op.result] = len(self.body[b])
            for v in op.args:
                if type(v) is int:
                    self.users[v].append(op)
            self.body[b].append(op)
            if op.name == "term":
                edges[b] = op.traits
                for t in op.traits:
                    self.pred[t].add(b)
        require(edges.keys() == self.body.keys() and self.pred.keys() <= edges.keys()
                and self.users.keys() <= self.defs.keys() and 0 in edges, "incomplete CFG or SSA")
        live, todo = set(), [0]
        while todo:
            b = todo.pop()
            if b not in live:
                live.add(b)
                todo.extend(edges[b])
        require(live == edges.keys(), "unreachable block")
        self.dom, self.loops, self.tails = hot.model.wave.Graph(self.body, edges, {}).regions()
        self.intern = {}
        self.labels = {}
        for op in ops:
            if op.result is None:
                continue
            if not structural(op):
                self.labels[op.result] = ("ssa", op.result)
                continue
            deps = tuple(self.label(v) for v in op.args)
            key = (op.name, op.traits, deps)
            self.labels[op.result] = ("expression", self.intern.setdefault(key, len(self.intern)))

    def label(self, value):
        return self.labels[value] if type(value) is int else value

    def eligible(self, op):
        if op.name not in READS or len(op.args) != 6:
            return None
        code, handle, offset, secondary, mask, alignment = op.args
        ann = self.defs.get(handle)
        if (code != num(139) or secondary != (3, 3, ()) or alignment != num(4)
                or mask not in [num(v, 2) for v in (1, 3, 7, 15)]
                or not ann or ann.name != ANNOTATE or ann.args[0] != num(216)
                or words(ann.args[2]) != (11, 0)):
            return None
        src = self.defs[ann.args[1]]
        if src.name == BIND:
            lo, hi, _, kind = words(src.args[1])
            if (lo != hi or kind or src.args != (num(217), src.args[1], num(lo), num(0, 1))):
                return None
        elif src.name != HEAP or src.args[0] != num(218) or src.args[2] != num(0, 1):
            return None
        uses = self.users[op.result]
        if not uses or any(u.name != "extract" or u.args != (op.result,)
                           or len(u.traits) != 1 or u.traits[0] not in range(4)
                           or not literal(mask) & (1 << u.traits[0]) for u in uses):
            return None
        return (op.name, op.traits, handle, self.label(offset), secondary, mask, alignment)

    def clean(self, first, later):
        """Walk backwards from just before the second read to the first.

        A backedge can re-enter the destination after its own suffix ran.
        Check that suffix too. Reaching the source cuts *that path only*.
        """
        a, b = first.block, later.block
        if a == b or a not in self.dom[b]:
            return False
        if any(o.name not in TRANSPARENT for o in self.body[b][:self.position[later.result]]):
            return False
        pending, checked = list(self.pred[b]), set()
        while pending:
            here = pending.pop()
            if here in checked:
                continue
            checked.add(here)
            if len(checked - {a}) > MAX_PATH:
                return False
            start = self.position[first.result] + 1 if here == a else 0
            if any(o.name not in TRANSPARENT for o in self.body[here][start:]):
                return False
            if here != a:
                if not self.pred[here]:
                    return False
                pending.extend(self.pred[here])
        return a in checked

    def opportunities(self, mode):
        require(mode in MODES, "wrong reuse mode")
        groups, pairs = defaultdict(list), {}
        sites = [o for o in self.ops if o.name in READS]
        require(len(sites) <= MAX_SITES, "excessive read count")
        for op in sites:
            key = self.eligible(op)
            if key is not None and self.loops[op.block]:
                groups[key].append(op)
        for group in groups.values():
            for later in group:
                for first in group:
                    if mode == "loop" and len(self.loops[later.block]) <= len(self.loops[first.block]):
                        continue
                    if self.clean(first, later):
                        pairs[later.result, first.result] = (
                            len(self.loops[first.block]), len(self.loops[later.block]))
        return pairs

    def project(self, links):
        # The only extra removals permitted are the last-use cascade
        # within the discarded reads' pure address expressions.
        counts = {v: len(self.users[v]) for v in self.defs}
        removed, todo = set(links), list(links)
        while todo:
            dead = self.defs[todo.pop()]
            for v in dead.args:
                if type(v) is not int:
                    continue
                counts[v] -= 1
                if not counts[v] and structural(self.defs[v]):
                    removed.add(v)
                    todo.append(v)
        return [replace(o, args=tuple(links.get(v, v) for v in o.args))
                for o in self.ops if o.result not in removed]


def witnesses(control, trial):
    """Each original field has a surviving, ordered extract in both arms."""
    def fields(ops):
        loads = {o.result: o for o in ops if o.name in READS}
        extracted = [(o, loads[o.args[0]]) for o in ops
                     if o.name == "extract" and o.args[0] in loads]
        return loads, extracted

    old, a = fields(control)
    new, b = fields(trial)
    require(len(a) == len(b), "lost a raw extract")
    links, survivors = {}, {}
    for (left, p), (right, q) in zip(a, b):
        require((left.block, left.traits, p.name) == (right.block, right.traits, q.name),
                "changed raw field, block or type")
        require(links.setdefault(p.result, q.result) == q.result, "split original read")
        if p.block == q.block:
            require(survivors.setdefault(q.result, p.result) == p.result, "same-block alias")
    require(links and set(links.values()) == survivors.keys(), "missing surviving tuple")
    pairs = {p: survivors[q] for p, q in links.items() if p != survivors[q]}
    require(len(old) - len(new) == len(pairs) > 0, "no reuse or unexplained deletion")
    return pairs


def normalized(ops):
    ids = {o.result: i for i, o in enumerate(ops) if o.result is not None}
    require(len(ids) == sum(o.result is not None for o in ops), "duplicate SSA result")
    for o in ops:
        require(all(type(v) is not int or v in ids for v in o.args), "missing residual dependency")
        args = tuple(ids[v] if type(v) is int else v for v in o.args)
        yield o.block, o.name, o.traits, args, o.result is not None


def dots(scan, pairs):
    """Recognize two ordered, identical 3-term sums in distinct branches.

    Each scalar keeps its original SSA identity. Only the other factor
    may refer to a previous loading site, through a proved alias. For this
    pilot demand unique sources and whole clusters, never a heuristic fit.
    """
    sources = defaultdict(set)
    for q, p in pairs:
        sources[q].add(p)
    groups = defaultdict(list)
    for root in scan.ops:
        if root.name != FMAD or root.args[0] != num(46):
            continue
        inner = scan.defs.get(root.args[3])
        if not inner or inner.name != FMAD or inner.traits != root.traits or inner.args[0] != num(46):
            continue
        mul = scan.defs.get(inner.args[3])
        if not mul or mul.name != "binary" or mul.traits not in ((2,), (2, 31)):
            continue
        factors, inputs = [], []
        for value, scalar in (mul.args, inner.args[1:3], root.args[1:3]):
            field = scan.defs.get(value)
            if (scalar not in scan.defs or not field or field.name != "extract"
                    or len(sources[field.args[0]]) != 1):
                break
            q = field.args[0]
            p, = sources[q]
            if scan.defs[q].name != RAW+"f32":
                break
            factors.append((p, field.traits[0], scalar))
            inputs.append(q)
        if len(factors) == 3:
            key = (tuple(factors), mul.traits, root.traits)
            groups[key].append((root, (mul.result, inner.result), tuple(inputs)))
    found = []
    for key, arms in groups.items():
        if len(arms) != 2:
            continue
        left, right = (arm[0].block for arm in arms)
        if left in scan.dom[right] or right in scan.dom[left]:
            continue
        blocks = {scan.defs[v].block for p, lane, scalar in key[0] for v in (p, scalar)}
        latest = [b for b in blocks if blocks <= scan.dom[b]]
        if len(latest) != 1:
            continue
        at, = latest
        if all(at in scan.dom[b] and at != b and len(scan.loops[at]) <= len(scan.loops[b])
               for b in (left, right)):
            found.append((at, key, arms))
    # The pilot also has a later, incomplete two-row match. Demand the
    # unique complete triple sharing the input vector and both branches.
    clusters = defaultdict(list)
    for at, key, arms in found:
        vector = tuple(scalar for p, lane, scalar in key[0])
        branches = tuple(root.block for root, _, _ in arms)
        clusters[vector, branches].append((at, key, arms))
    complete = [c for c in clusters.values() if len(c) == 3]
    require(len(complete) == 1, "missing or ambiguous reduced chains")
    return complete[0]


def reduce_expected(scan, chains):
    # Six instructions per new scalar. Carry flags, opcode and every
    # operand in its original order. Do not speculate a raw read.
    insert, links, dead, allowed, raw = defaultdict(list), {}, set(), set(), {}
    fresh = max(scan.defs) + 1
    for at, (factors, flags, signature), arms in chains:
        for i, (source, lane, scalar) in enumerate(factors):
            insert[at].append(hot.Op(at, "extract", (lane,), (source,), fresh))
            if i == 0:
                op = hot.Op(at, "binary", flags, (fresh, scalar), fresh+1)
            else:
                op = hot.Op(at, FMAD, signature, (num(46), fresh, scalar, fresh-1), fresh+1)
            insert[at].append(op)
            fresh += 2
        for root, arithmetic, loads in arms:
            dead.add(root.result)
            links[root.result] = fresh-1
            allowed.update(arithmetic)
            for q, (p, lane, scalar) in zip(loads, factors):
                require(raw.setdefault(q, p) == p, "inconsistent source read")
    out = []
    for op in scan.ops:
        if op.name == "term":
            out.extend(insert[op.block])
        out.append(replace(op, args=tuple(links.get(v, v) for v in op.args)))
    counts = defaultdict(int)
    for op in out:
        for v in op.args:
            if type(v) is int:
                counts[v] += 1
    todo = list(dead)
    while todo:
        v = todo.pop()
        require(counts[v] == 0, "reduced value still consumed")
        for u in scan.defs[v].args:
            if type(u) is not int:
                continue
            counts[u] -= 1
            if not counts[u] and (u in raw or u in allowed or structural(scan.defs[u])):
                dead.add(u)
                todo.append(u)
    require(raw.keys() <= dead, "partial matrix use")
    return [op for op in out if op.result not in dead], raw


def reduction(scan, trial, pairs):
    chains = dots(scan, pairs)
    target = list(normalized(trial))
    # Block order in the serialized control need not be dominator order.
    # Exhaust at most 3! placements, all with the same fixed insertion blocks.
    for order in permutations(chains):
        expected, links = reduce_expected(scan, order)
        if list(normalized(expected)) == target:
            return links, sorted(at for at, key, arms in order)
    raise ValueError("changed reduced operands, motion, arithmetic or residual")


def pressure(ops):
    # Count one value per live component of a given raw tuple. Multiple
    # extractions of exactly the same field do not add independent bits.
    loads = {o.result for o in ops if o.name in READS}
    aliases, first = {}, {}
    for o in ops:
        if o.name == "extract" and o.args[0] in loads:
            source = first.setdefault((o.args, o.traits), o)
            if source.result != o.result:
                aliases[o.result] = source.result
    return hot.model.pressure([replace(o, args=tuple(aliases.get(v, v) for v in o.args))
                               for o in ops if o.result not in aliases])


def check(control, trial, mode):
    scan = Control(control)
    pairs = scan.opportunities(mode)
    reduced = []
    if mode == "reduce":
        links, reduced = reduction(scan, trial, pairs)
    else:
        links = witnesses(control, trial)
        require(links.items() <= pairs.keys(), "invalid forwarding or memory path")
        expected = scan.project(links)
        require(list(normalized(expected)) == list(normalized(trial)), "changed ordered residual program")
    stats = []
    for q, p in links.items():
        first, later = scan.defs[p], scan.defs[q]
        stats.append(dict(blocks=[first.block, later.block], depths=pairs[q, p],
                          mask=literal(first.args[4]), handle=first.args[1]))
    return dict(eligible_sites=len({q for q, p in pairs}), removed_reads=len(links), reductions=reduced,
                removed_ops=len(control)-len(trial), witnesses=stats, blocks=len(scan.body),
                before_raw=sum(o.name in READS for o in control),
                after_raw=sum(o.name in READS for o in trial),
                before_live=pressure(control), after_live=pressure(trial),
                loop_tails=sorted(scan.tails))


def decode(data):
    chunks, rec = hot.parts(data, "Cs")
    types, values, decl = hot.dx.declarations(rec)
    named, props, sigs, kinds = hot.metadata(rec, values)
    require(types[1:4] == [(7, (1,)), (7, (8,)), (7, (32,))], "unexpected integer types")
    abi = (chunks, decl, rec[17], named, props, sigs, kinds)
    return abi, hot.instructions(rec, types, values)


def settings(control, trial, mode):
    old = control.decode("ascii").splitlines()
    new = trial.decode("ascii").splitlines()
    require(mode in MODES and sorted(new) == sorted([*old, "LARP_RECORD_REUSE=" + mode]),
            "changed switches or hardware profile")


def audit(root, folder, mode):
    from blake3 import blake3

    prior = json.loads(hot.seen.checked(root/"loops-audit-01.json", CONTROL))
    selection = json.loads(hot.seen.checked(root/"selection.json", hot.seen.PINS["selection.json"]))
    base = root/"loops-01"
    control = {k: hot.seen.checked(base.with_suffix(".log") if k == "log" else base/k, sha)
               for k, sha in prior["inputs"].items()}
    trial = {k: (folder.with_name(folder.name + ".log") if k == "log" else folder/k).read_bytes()
             for k in control}
    log = trial["log"].decode()
    hot.joint.sdk_log(log, "observed_bindings")
    require(not trial["declined.txt"] and log.splitlines().count(
        "observed bindings sources=137 validated=208") == 1, "declined or partial export")
    settings(control["settings.txt"], trial["settings.txt"], mode)
    old, new = (hot.manifest(arm["layout.tsv"], selection["sources"]) for arm in (control, trial))
    expected = {".".join(key) + ".dxil" for key in old}
    for d in (base, folder):
        require({f.name for f in d.glob("*.dxil")} == expected, "unexpected inventory")
    result = None
    for key, m in old.items():
        name = ".".join(key)
        a, b = (hot.joint.read(d/(name + ".dxil")) for d in (base, folder))
        require(blake3(a).hexdigest() == m["module"] and blake3(b).hexdigest() == new[key]["module"],
                "wrong shader bytes")
        require(dict(m, module=new[key]["module"]) == new[key], "changed host layout")
        if name != PILOT:
            require(a == b, f"changed non-pilot shader {name}")
            continue
        abi, before = decode(a)
        revised, after = decode(b)
        require(abi == revised, "changed stage metadata, ABI, flags or declarations")
        result = dict(check(before, after, mode), before_sha256=sha256(a).hexdigest(),
                      after_sha256=sha256(b).hexdigest())
    require(result is not None, "missing pilot")
    return dict(schema="puffin-record-reuse-v1", mode=mode, control=CONTROL,
                inputs={k: sha256(v).hexdigest() for k, v in trial.items()}, pilot=PILOT,
                unchanged=len(old)-1, **result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("observed", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--mode", choices=MODES, required=True)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    proof = audit(args.observed, args.trial, args.mode)
    data = (json.dumps(proof, indent=2, sort_keys=True, allow_nan=False) + "\n").encode()
    if args.out:
        with args.out.open("xb") as stream:
            stream.write(data)
        print("SHA-256", sha256(data).hexdigest(), "removed reads", proof["removed_reads"],
              "removed ops", proof["removed_ops"], "unchanged", proof["unchanged"])
    else:
        sys.stdout.buffer.write(data)
