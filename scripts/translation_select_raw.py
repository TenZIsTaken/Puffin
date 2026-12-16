"""Check late selection of raw addresses on trusted, SDK-validated 89d5 PS dumps.

The control is a pinned, read-only DXIL program. Treat all SSA edges outside
the one rewritten block as opaque slots and compare the complete remaining
program, including outgoing edges and loop-carried values. For each possible
value of UMin(x,7), substitute that value in both programs. Only simplify
integer equality, selection and modular addition/shift within the block.
Keep unsigned clamps, byte bias, handle, component, alignment, sample and
floating-point operands exact. Compare the issued reads as a multiset.
This is a structural test for defined executions, immutable data and valid
bindings. It cannot predict driver scheduling or actual texture latency.
"""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require

NAME = "052e365ca656d85f.89d5a095bc21a6dd.8.base.dxil"
SHA = "2998916898e21dc41631adabf5f16767e1136efe7d4846f4be5f257f17dbfada"
RAW = "dx.op.rawBufferLoad.f32"
MIN = "dx.op.binary.i32"
BLOCK = 9
MASK = (1 << 32)-1
REMOVED = Counter({RAW: 168, "extract": 168, "select": 168, MIN: 168, "binary": 336, "compare": 7})
PURE = {RAW, MIN, "binary", "compare", "select", "extract"}
PRESERVE = {"cast", "dx.op.tertiary.f32", "dx.op.createHandleFromHeap",
            "dx.op.createHandleFromBinding", "dx.op.annotateHandle", "dx.op.sampleBias.f32", "term"}


def word(arg):
    if isinstance(arg, tuple) and arg[:2] == (4, 3):
        return dx.integer(arg) & MASK


def add(x, y):
    if type(x) is int and type(y) is int:
        return (x+y) & MASK
    if type(x) is int or type(y) is int:
        expr, n = (y, x) if type(x) is int else (x, y)
        if expr[0] == "plus":
            _, expr, delta = expr
            n = (n+delta) & MASK
        return ("plus", expr, n) if n else expr


def specialize(op, args):
    if op.name == "binary" and op.traits == (0,):
        return add(*args)
    if op.name == "binary" and op.traits == (7,) and all(type(a) is int for a in args):
        require(0 <= args[1] < 32, "invalid shift")
        return (args[0] << args[1]) & MASK
    if op.name == "compare" and op.traits == (32,) and all(type(a) is int for a in args):
        return args[0] == args[1]
    if op.name == "select" and not op.traits and type(args[2]) is bool:
        return args[0] if args[2] else args[1]


class Slice:
    def __init__(self, ops):
        self.inside = [op for op in ops if op.block == BLOCK]
        outside = [op for op in ops if op.block != BLOCK]
        self.boundary = {op.result: ("opaque", i) for i, op in enumerate(outside) if op.result is not None}
        self.residual = [((op.block, op.name, op.traits, op.result is not None), op.args)
                         for op in outside]
        require(self.inside and self.inside[-1].name == "term" and
                all(op.name in PURE | PRESERVE and op.result is not None for op in self.inside[:-1]),
                "unrecognized operation or control flow")
        tests = [op for op in self.inside if op.name == MIN and word(op.args[0]) == 40
                 and word(op.args[1]) == 7 and len(op.args) == 3]
        require(len(tests) == 1, "expected unique UMin(7, x) selector")
        self.selector = tests[0].result
        self.counts = Counter(op.name for op in self.inside)

    def evaluate(self, selector, symbols):
        values = dict(self.boundary)
        reads = Counter()
        trace = []

        def symbol(value):
            if type(value) is int:
                require(value in values, "missing or forward definition")
                return values[value]
            numeric = word(value)
            return ("literal", value) if numeric is None else numeric

        for op in self.inside:
            args = tuple(map(symbol, op.args))
            key = (op.name, op.traits, args)
            if op.name in PRESERVE or op.result == self.selector:
                trace.append(key)
            if op.name == RAW:
                reads[key] += 1
            if op.result is None:
                continue
            require(op.result not in values, "duplicate instruction")
            # Intern only structurally identical terms. There is no FP fold.
            value = specialize(op, args)
            if op.result == self.selector:
                value = selector
            if value is None:
                value = ("ssa", symbols.setdefault(key, len(symbols)))
            values[op.result] = value
        return reads, trace, [(meta, tuple(map(symbol, args))) for meta, args in self.residual]


def validate(left, right):
    require(left.counts == right.counts + REMOVED, "unexpected instruction differences")
    require(left.counts[RAW] == 195 and right.counts["compare"] == right.counts["select"] == 0,
            "unverified coverage")
    for k in range(8):
        symbols = {}
        reads, trace, body = left.evaluate(k, symbols)
        issued, candidate_trace, candidate_body = right.evaluate(k, symbols)
        require(issued <= reads and (reads-issued).total() == 168, f"new address or read shape at {k}")
        require(trace == candidate_trace, f"changed selector or retained operation at {k}")
        require(body == candidate_body, f"changed outgoing value or residual at {k}")


def load(folder):
    log = folder.with_name(folder.name + ".log").read_text(encoding="utf-8-sig")
    require("test result: ok. 1 passed; 0 failed;" in log
            and "relocated 052e365ca656d85f+89d5a095bc21a6dd offset=8" in log, "missing SDK validation")
    blob = (folder/NAME).read_bytes()
    return sha256(blob).hexdigest(), dx.parse(blob, False)


def audit(control, trial):
    before, a = load(control)
    after, b = load(trial)
    require(before == SHA and before != after, "wrong input or no rewrite")
    require((a.abi, a.rows, a.deps, a.accesses) == (b.abi, b.rows, b.deps, b.accesses),
            "interface, declaration or dependency changed")
    validate(Slice(a.ops), Slice(b.ops))
    return dict(control=before, candidate=after, selector_cases=8, removed=REMOVED,
                operations=[len(a.ops), len(b.ops)],
                raw_loads=[sum(op.name.startswith("dx.op.rawBufferLoad") for op in s.ops)
                           for s in (a, b)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    a = parser.parse_args()
    print(json.dumps(audit(a.control, a.candidate), indent=2))
