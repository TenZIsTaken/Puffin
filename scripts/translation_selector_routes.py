"""Audit the two scalar selector route trials without device or compiler use.

python -IB scripts/translation_selector_routes.py ADAPTIVE SELECTOR ROUTES [--out NEW.json]

Read only the two <hash>.base.dxil files per private SDK output directory.
First verify the table rewrite against the pinned original. Then interpret
the actual four-test CFG for all five-bit keys. Derive the exact union,
hit columns and miss-only carriers, preserving unknown inputs by identity.
Check a predicted complete residual program, including side effects, FP
flags, edge labels and shifted SSA references, against the route trial.

Requires valid SDK-checked DXIL and defined original keys. This does not
validate a device, invocation counts, timing, or gameplay equivalence.
"""
import argparse
from collections import defaultdict
from dataclasses import dataclass, replace
from hashlib import sha256
import json
from pathlib import Path
import struct
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_selector as scalar
from translation_selector import Op, dx, hot, num, require, word


SELECTOR = {
    "5cf00dc39042edaf": "e6c334030ab32d2fdf37096e98e0127b6187f0266c0ef75a37c826bf5a78e81b",
    "940c2635dc1312f4": "29a73d9736150352a2f3bd5ab76a992f7dfb13ef5cefb1deb398713034d67ad8",
}


def literal(bits):
    require(0 <= bits < 1 << 32, "not a DWORD")
    return num(bits) if bits < 1 << 31 else (4, 3, (2*((1 << 32)-bits)+1,))


@dataclass(frozen=True)
class Route:
    head: int
    join: int
    miss: int
    hits: tuple
    outputs: tuple
    carriers: tuple
    key: int
    selector: int


def edge(op, predecessor):
    require(op.name == "phi" and op.traits[1:].count(predecessor) == 1, "ambiguous PHI input")
    return op.args[op.traits[1:].index(predecessor)]


class Graph:
    def __init__(self, ops):
        self.ops = ops
        self.blocks, self.defs, self.preds = defaultdict(list), {}, defaultdict(set)
        for op in ops:
            block = self.blocks[op.block]
            require(not block or block[-1].name != "term", "duplicate block")
            block.append(op)
            if op.name == "term":
                for target in op.traits:
                    self.preds[target].add(op.block)
            if op.result is not None:
                require(op.result >= 0 and op.result not in self.defs, "invalid SSA definition")
                self.defs[op.result] = op
        require(list(self.blocks) == list(range(len(self.blocks)))
                and all(b[-1].name == "term" for b in self.blocks.values())
                and self.preds.keys() <= self.blocks.keys()
                and self.reachable() == self.blocks.keys(), "unknown or incomplete CFG")
        for op in ops:
            if op.name == "phi":
                require(len(op.args) == len(op.traits)-1 == len(self.preds[op.block])
                        and set(op.traits[1:]) == self.preds[op.block], "missing or extra PHI edge")

    def reachable(self, skip=None):
        todo, seen = [0], set()
        while todo:
            here = todo.pop()
            if here not in seen and here != skip:
                seen.add(here)
                todo.extend(self.blocks[here][-1].traits)
        return seen

    def table_input(self):
        pointers = [o for o in self.ops if o.name == "gep" and o.args[0] == ("symbol", scalar.NAME)]
        require(len(pointers) == 1, "missing or duplicated selector pointer")
        ptr, = pointers
        loads = [o for o in self.ops if ptr.result in o.args]
        key = self.defs[ptr.args[2]]
        require(len(loads) == 1 and loads[0].name == "load" and loads[0].traits == (3, 3, 0)
                and key.name == "binary" and key.traits == (10,) and key.args[0] == num(31)
                and key.block == ptr.block == loads[0].block and ptr.args[1] == num(0),
                "unbounded membership shift or unknown lookup")
        return key.result, loads[0].result

    def arm(self, b, selector, stride):
        """Recognize the two specific serialized shapes, including both pads."""
        ops = self.blocks.get(b, ())
        if len(ops) != (5 if stride == 1 else 3):
            return None
        mask, cmp = ops[:2]
        if not (mask.name == "binary" and mask.traits == (10,) and mask.args[1] == selector
                and word(mask.args[0]) and cmp.name == "compare" and cmp.traits == (32,)
                and cmp.args == (mask.args[0], mask.result) and ops[-1].args == (cmp.result,)):
            return None
        if stride == 1:
            if any(o.name != "select" or o.traits or o.args[2] != cmp.result for o in ops[2:-1]):
                return None
        else:
            if ops[-1].traits != (b+2, b+1):
                return None
            for pad in (b+1, b+2):
                if self.blocks.get(pad) != [Op(pad, "term", (b+3,), (), None)]:
                    return None
            ops = self.blocks.get(b+3, ())
            if (len(ops) != 4 or ops[-1].args != (cmp.result,)
                    or any(o.name != "phi" or o.traits != (3, b+1, b+2) for o in ops[:-1])):
                return None
        if len(ops[-1].traits) == 2 and ops[-1].traits[1] == b+stride:
            return ops[-1].traits[0]
        return None

    def route(self):
        key, selector = self.table_input()
        matches = []
        for stride in (1, 4):
            arms = {b: self.arm(b, selector, stride) for b in self.blocks}
            for b in arms:
                hits = tuple(arms.get(b+i*stride) for i in range(4))
                if None not in hits:
                    matches.append((b, stride, hits))
        require(len(matches) == 1, "ambiguous or missing four-arm path")
        head, stride, hits = matches[0]
        miss, join = head+4*stride, hits[0]+1
        require(hits == tuple(range(join-1, join-5, -1)) and miss < min(hits)
                and all(self.blocks[h] == [Op(h, "term", (join,), (), None)] for h in hits),
                "unexpected hit path or effect")
        inner = set(range(head, miss)) | set(hits)
        require(self.defs[selector].block < head and head not in self.reachable(self.defs[selector].block)
                and self.preds[head].isdisjoint(inner) and self.preds[miss] == {miss-1}
                and self.blocks[miss][0].name != "phi", "unproved entry or miss dominance")
        for b in inner-{head}:
            require(self.preds[b] <= inner, "side entry into folded path")
        outputs = tuple(o for o in self.blocks[join] if o.name == "phi")
        require(len(outputs) == (3 if stride == 1 else 9)
                and all(o.traits[1:] == (*hits, join-5) for o in outputs), "join column layout")
        values = {op.result for b in inner for op in self.blocks[b] if op.result is not None}
        escaped, without_miss = set(), self.reachable(miss)
        for op in self.ops:
            if op.block in inner:
                continue
            for i, v in enumerate(op.args):
                if v in values:
                    site = op.traits[i+1] if op.name == "phi" else op.block
                    if op.name == "phi" and op.block == join and site in hits:
                        continue
                    require(site not in without_miss, "unproved use of a miss-only value")
                    escaped.add(v)
        require(len(escaped) == (3 if stride == 4 else 1), "wrong number of miss-only carriers")
        return Route(head, join, miss, hits, outputs, tuple(sorted(escaped)), key, selector)

    def execute(self, r, key, value):
        """Trace one key. Preserve every external SSA or typed FP constant
        as itself, without guessing values on the unknown incoming path.
        """
        env = {r.selector: literal(value), r.key: num(key)}

        def read(v):
            if v in env:
                return env[v]
            if type(v) is int:
                require(v in self.defs and self.defs[v].block < r.head,
                        "undefined local or unavailable external input")
            else:
                require(v[:2] in ((4, 3), (6, 4)), "unknown or undefined literal")
            return v

        prev, b = None, r.head
        for _ in range(r.miss-r.head+1):
            if b == r.miss:
                return False, tuple(read(v) for v in r.carriers)
            if b in r.hits:
                return True, tuple(read(edge(o, b)) for o in r.outputs)
            require(r.head <= b < r.miss, "unknown exit")
            for op in self.blocks[b]:
                if op.name == "term":
                    pred = read(op.args[0]) if op.args else True
                    require(type(pred) is bool, "unknown branch test")
                    prev, b = b, op.traits[0 if pred else 1]
                elif op.name == "phi":
                    env[op.result] = read(edge(op, prev))
                elif op.name == "binary" and op.traits == (10,):
                    a, c = op.args
                    env[op.result] = literal(word(read(a)) & word(read(c)))
                elif op.name == "compare" and op.traits == (32,):
                    a, c = op.args
                    env[op.result] = word(read(a)) == word(read(c))
                elif op.name == "select":
                    yes, no, cond = map(read, op.args)
                    require(type(cond) is bool, "unknown select predicate")
                    env[op.result] = yes if cond else no
                else:
                    raise ValueError("unsupported operation or effect")
        raise ValueError("nonterminating route")


def prove(graph, route, table):
    """For each exit solve the bit constraints on every column. A column is
    constant (possibly an original SSA token), the table word, or an exact
    AND projection. Unconstrained bits are zero in an emitted mask.
    """
    require(len(table) == 32, "wrong lookup domain")
    rows = [graph.execute(route, n, x) for n, x in enumerate(table)]
    hits = [n for n, (hit, _) in enumerate(rows) if hit]
    misses = [n for n, (hit, _) in enumerate(rows) if not hit]
    require(len(hits) == 5 and len(misses) == 27, "wrong hit or miss coverage")
    include = sum(1 << n for n in hits)
    b = route.head
    ops = [Op(b, "binary", (8,), (literal(include), route.key), -1),
           Op(b, "binary", (10,), (-1, num(1)), -2),
           Op(b, "compare", (33,), (num(0), -2), -3)]
    masks = {}

    def hit_value(i):
        vals = [rows[n][1][i] for n in hits]
        if len(set(vals)) == 1:
            return vals[0]
        if vals == [literal(table[n]) for n in hits]:
            return route.selector
        ones = zeros = 0
        for n, v in zip(hits, vals):
            need = word(v)
            require(need & ~table[n] == 0, "impossible projection")
            ones |= need
            zeros |= table[n] & ~need
        require(not ones & zeros, "inconsistent output bits")
        ident = -len(ops)-1
        masks[ident] = ones
        ops.append(Op(b, "binary", (10,), (literal(ones), route.selector), ident))
        return ident

    outputs = tuple(hit_value(i) for i in range(len(route.outputs)))
    fallback = rows[misses[0]][1]
    require(all(type(v) is int and v >= 0 for v in fallback), "unexpected miss reconstruction")
    # Re-evaluate the reduced branch and both output forms on all 32 inputs.
    for n, (hit, row) in enumerate(rows):
        require(bool((include >> n) & 1) == hit, "route mismatch")
        values = tuple(literal(table[n]) if v == route.selector else
                       literal(table[n] & masks[v]) if v in masks else v for v in outputs)
        require((values if hit else fallback) == row, "hit values or miss carriers differ")
    ops.append(Op(b, "term", (route.join, route.miss), (-3,), None))
    return ops, outputs, fallback, [literal(include), *map(literal, masks.values())]


def compare_ops(before, after, table):
    graph = Graph(before)
    route = graph.route()
    inserted, outputs, carriers, constants = prove(graph, route, table)
    removed = set(range(route.head+1, route.miss)) | set(route.hits)
    blocks = [b for b in graph.blocks if b not in removed]
    labels = {b: i for i, b in enumerate(blocks)}
    substitutions = dict(zip(route.carriers, carriers))
    columns = {o.result: value for o, value in zip(route.outputs, outputs)}
    expected = []
    for b in blocks:
        for op in (inserted if b == route.head else graph.blocks[b]):
            traits, args = op.traits, op.args
            if op.result in columns:
                # The existing fifth edge survives. Only the four hit edges
                # are replaced, with a single new edge from the head.
                traits = (traits[0], traits[-1], route.head)
                args = (args[-1], columns[op.result])
            if op.name == "term":
                traits = tuple(labels[t] for t in traits)
            elif op.name == "phi":
                traits = (traits[0], *(labels[t] for t in traits[1:]))
            args = tuple(substitutions.get(v, v) for v in args)
            expected.append(replace(op, block=labels[b], traits=traits, args=args))
    require(len(expected) == len(after), "unexpected operation count")
    require(all((o.result is None or o.result >= 0) and all(
        type(v) is not int or v >= 0 for v in o.args) for o in after), "invalid SSA index")
    try:
        for i, (a, b) in enumerate(zip(hot.model.normalized(expected),
                                       hot.model.normalized(after), strict=True)):
            require(a == b, f"unexpected operation, edge or dependency at {i}")
    except KeyError as error:
        raise ValueError("missing SSA reference") from error
    return constants, dict(tests=4, keys_checked=len(table), hit_keys=word(constants[0]).bit_count(),
                           miss_keys=len(table)-word(constants[0]).bit_count(), outputs=len(outputs),
                           carriers=len(carriers), projected_masks=len(constants)-1,
                           diamond=route.miss-route.head == 16, original_blocks=len(graph.blocks),
                           trial_blocks=len(blocks), original_ops=len(before), trial_ops=len(after),
                           trial_phi_edges=sum(len(o.args) for o in after if o.name == "phi"))


def abi(old, new, constants):
    """No changes except the membership literal and proven projections,
    inserted immediately after the existing immutable array initializer.
    """
    _, values, decl = dx.declarations(old)
    _, _, other = dx.declarations(new)
    require(decl == other and all(old[k] == new[k] for k in (8, 9, 10, 14, 17)),
            "changed declarations, types or array")
    init = decl[0][-1][3]
    ids = [i for i, v in values.items() if v == init]
    require(len(ids) == 1 and decl[0][-1][0] == scalar.NAME, "ambiguous selector initializer")
    at = ids[0]
    extra = list(dict.fromkeys(v for v in constants if v not in values.values()))
    require(extra, "expected new membership constant")
    pos = max(i for i, (k, _) in enumerate(old[11]) if k == 7)
    require(old[11][pos+1][0] == 1
            and len(old[14])+sum(k != 1 for k, _ in old[11][:pos]) == at,
            "unexpected constants after selector")
    pool = [(1, (3,))]+[(4, v[2]) for v in extra]
    require(new[11] == old[11][:pos+1]+pool+old[11][pos+1:], "unrelated constant change")
    metadata = [(k, (a[0], a[1]+len(extra)) if k == 2 and a[1] > at else a) for k, a in old[15]]
    require(new[15] == metadata, "metadata drift")


def compare(source, adaptive, before, after):
    require(sha256(before).hexdigest() == SELECTOR[source], "wrong scalar selector control")
    initial = scalar.compare(source, adaptive, before)
    try:
        chunks, old, ops = scalar.decode(before)
        candidate, new, trial = scalar.decode(after)
        require(chunks == candidate, "non-DXIL container change")
        _, _, decl = dx.declarations(old)
        table = tuple(map(word, decl[0][-1][3][2]))
        constants, proof = compare_ops(ops, trial, table)
        abi(old, new, constants)
    except (KeyError, IndexError, TypeError, struct.error) as error:
        raise ValueError("unsupported scalar route module") from error
    return dict(selector_proof=initial, trial_sha256=sha256(after).hexdigest(), **proof)


def audit(adaptive, selector, routes):
    programs = {}
    for source in SELECTOR:
        name = source+".base.dxil"
        try:
            programs[source] = compare(source, *(hot.joint.read(folder/name)
                                                 for folder in (adaptive, selector, routes)))
        except ValueError as error:
            raise ValueError(f"{source}: {error}") from error
    return dict(scope="Static scalar route checks on two pinned selectors, assuming defined inputs. "
                "No device output or timing claims.", programs=programs)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("adaptive", type=Path)
    parser.add_argument("selector", type=Path)
    parser.add_argument("routes", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    try:
        data = json.dumps(audit(args.adaptive, args.selector, args.routes), indent=2, sort_keys=True)
        if args.out:
            with args.out.open("x", encoding="utf-8") as stream:
                print(data, file=stream)
        else:
            print(data)
    except (ValueError, OSError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
