"""Check the six bounded mesh loops against the SDK-validated adc5 control.

Use observed-01/adaptive-01 and an observed_bindings export with only
LARP_RECORD_ADDRESS=1 added. Analyze both DXIL programs independently.
Trace all changed byte addresses, enumerate every possible induction and
shift input, and compare the entire remaining instruction graph including
control flow, signatures and effects. Requires well-formed DXIL and defined
source behavior. Does not infer dynamic trip counts or driver performance.
"""
import argparse
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require

NAME = "adc5c689b0552cc2.base.dxil"
CONTROL = "7235a26fda1ba4b5916cf3f6360ed3fbd2544ba85503a5f596329d8d40522701"
HEADS = {81: 60, 89: 144, 142: 60, 150: 144, 266: 60, 274: 144}
UM = "dx.op.binary.i32"
RAW = "dx.op.rawBufferLoad.f32"
LANES = (0, 4, 8, 12)
LIMIT = 256


def num(x):
    return 4, 3, (x * 2,)


def literal(v):
    require(type(v) is tuple and v[:2] == (4, 3), "expected i32 literal")
    x = dx.integer(v)
    require(0 <= x < 1 << 31 and v == num(x), "unexpected literal")
    return x


def counters(blocks, head, tail, definitions):
    """Both phis start at zero and advance once on the same edge.

    The backedge is the false successor of an OR with the watchdog.
    Regardless of the other predicate, both values are then at most 255.
    """
    edges = [(source, target) for source, body in blocks.items()
             for target in body[-1].traits if head <= target <= tail]
    require(sorted(b for b, t in edges if t == head) == [head-1, tail],
            "ambiguous induction entry")
    require(all(head <= b < t for b, t in edges if t != head),
            "second entry or inner cycle")
    watch, index = blocks[head][:2]
    for phi in (watch, index):
        require(phi.name == "phi" and phi.traits == (3, head-1, tail)
                and len(phi.args) == 2 and phi.args[0] == num(0), "unexpected loop phi")
        inc = definitions[phi.args[1]]
        require((inc.block, inc.name, inc.traits, inc.args) ==
                (tail, "binary", (0,), (phi.result, num(1))), "incorrect induction")
    end = blocks[tail][-1]
    require(end.name == "term" and end.traits == (tail+1, head) and len(end.args) == 1,
            "invalid exit edge")
    test = definitions[end.args[0]]
    require(test.block == tail and test.name == "binary" and test.traits == (11,)
            and len(test.args) == 2, "missing watchdog or")
    cmp = definitions[test.args[1]]
    require((cmp.block, cmp.name, cmp.traits, cmp.args) ==
            (tail, "compare", (35,), (watch.args[1], num(LIMIT))), "invalid unsigned bound")
    return index.result


def expression(blocks, head, index):
    """Slice back from every raw address up to its two live operands.

    Accept only plain unsigned arithmetic. Stop at the actual bias mask.
    The bias producer and both recurrences remain in the exact graph.
    """
    body = blocks[head]
    local = {op.result: op for op in body if op.result is not None}
    reads = [op for op in body if op.name == RAW]
    take, shifts = set(), set()

    def visit(key, user):
        if type(key) is not int:
            literal(key)
            return
        require(key < user and key in local, "address depends on unsupported value")
        if key == index or key in take:
            return
        op = local[key]
        if op.name == "binary" and op.traits == (10,) and op.args[1] == num(12):
            shifts.add(key)
            return
        require((op.name == "binary" and op.traits in ((0,), (1,), (2,))
                 and len(op.args) == 2)
                or (op.name == UM and op.traits == (0, 32768, 26)
                    and len(op.args) == 3 and op.args[0] == num(40)),
                "unexpected address operator")
        take.add(key)
        for arg in op.args:
            visit(arg, key)

    for op in reads:
        require(len(op.args) == 6 and op.args[0] == num(139), "unknown raw load")
        visit(op.args[2], op.result)
    require(len(shifts) == 1, "ambiguous bias")
    return shifts.pop(), reads, [o for o in body if o.result in take]


def evaluate(inputs, reads, expr):
    env = dict(inputs)
    def arg(a):
        return env[a] if type(a) is int else literal(a)

    for op in expr:
        a, b = map(arg, op.args[-2:])
        if op.name == UM:
            c = min(a, b)
        elif op.traits == (0,):
            c = a+b
        elif op.traits == (1,):
            c = a-b
        else:
            c = a*b
        require(0 <= c < 1 << 32, "wrapping address")
        env[op.result] = c
    return tuple(arg(op.args[2]) for op in reads)


def inspect(ops, original, *, shared=True):
    blocks = defaultdict(list)
    defs = {}
    for op in ops:
        blocks[op.block].append(op)
        if op.result is not None:
            require(op.result not in defs, "duplicate SSA definition")
            defs[op.result] = op
    require(all(b[-1].name == "term" for b in blocks.values()), "missing terminator")
    scratch, anchors, values, detail = set(), {}, {}, {}
    for site, stride in HEADS.items():
        h = site if shared else site-2
        step = counters(blocks, h, h if stride == 60 else h+5, defs)
        bias, raw, expr = expression(blocks, h, step)
        require(len(raw) == (5 if stride == 60 else 10), "wrong raw read count")
        require(sum(o.name == UM for o in expr) == (len(raw) if original else 0),
                "wrong number of clamps")
        scratch.update(o.result for o in expr)
        for op in raw:
            anchors[op.result] = (step, bias)
        widths = []
        for op in raw:
            mask = dx.integer(op.args[4])
            require(mask in (1, 3, 7, 15) and op.args[4] == (4, 2, (mask*2,))
                    and op.args[5] == num(4), "unexpected mask or alignment")
            widths.append(mask.bit_count()*4)
        spans = []
        for i in range(LIMIT):
            for b in LANES:
                v = evaluate({step: i, bias: b}, raw, expr)
                require(all(start % 4 == 0 and i*stride+b <= start
                            and start+size <= (i+1)*stride+b for start, size in zip(v, widths)),
                        "field outside record or unaligned")
                values[h, i, b] = v
                spans.append(max(start+size-1 for start, size in zip(v, widths)))
        detail[h] = dict(stride=stride, fields=len(raw), last_byte=max(spans),
                         arithmetic=len(expr), combinations=LIMIT*len(LANES))

    kept = [o for o in ops if o.result not in scratch]
    ids = {o.result: j for j, o in enumerate(kept) if o.result is not None}

    def edge(v):
        if type(v) is not int:
            return v
        require(v in ids, "address escapes private slice")
        return ids[v]

    stream = []
    for op in kept:
        args = list(op.args)
        if op.result in anchors:
            args[2] = ("verified", *map(edge, anchors[op.result]))
        stream.append((op.block, op.name, op.traits, tuple(map(edge, args)), op.result is not None))
    return stream, values, detail


def compare(control, trial, *, shared=True):
    require((control.abi, control.deps, control.rows, control.accesses) ==
            (trial.abi, trial.deps, trial.rows, trial.accesses), "changed mesh interface")
    left, a, base = inspect(control.ops, True, shared=shared)
    right, b, after = inspect(trial.ops, False, shared=shared)
    require(a == b, "raw byte address mismatch")
    require(left == right, "changed residual program")
    return dict(original=len(control.ops), candidate=len(trial.ops),
                identical_operations=len(left), addresses=sum(map(len, a.values())),
                control_headers=base, trial_headers=after, score=False)


def audit(control, trial):
    baseline, changed = [(d/NAME).read_bytes() for d in (control, trial)]
    require(sha256(baseline).hexdigest() == CONTROL, "wrong control")
    flags = [(d/"settings.txt").read_text(encoding="ascii").splitlines() for d in (control, trial)]
    require(sorted(flags[1]) == sorted([*flags[0], "LARP_RECORD_ADDRESS=1"]), "other settings changed")
    log = trial.with_suffix(".log").read_text(encoding="utf-8-sig")
    require("observed_bindings ... ok" in log and "test result: ok. 1 passed; 0 failed;" in log
            and not (trial/"declined.txt").read_bytes(), "missing SDK acceptance")
    return dict(control_sha256=CONTROL, candidate_sha256=sha256(changed).hexdigest(),
                **compare(dx.parse(baseline, True), dx.parse(changed, True)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    data = json.dumps(audit(args.control, args.trial), indent=2, sort_keys=True)
    if args.out:
        with args.out.open("x", encoding="ascii") as f:
            print(data, file=f)
    print(data)
