"""Verify exact direction selection at all six looped 1cd9 cube samples.

Check regular and quad SDK outputs. Symbolic leaves carry their entire
floating point identity, including rounding and negative zero. Enumerate
all five predicates independently over false, true and poison. Never
recreate texture coordinates with real-number arithmetic. This check
covers the pinned modules, not live resources or emitted driver code.
"""
import argparse
from collections import Counter
from hashlib import sha256
from itertools import product
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import require

SOURCE = "1cd9bc634417a981"
CONTROLS = {
    "base": "8d8954c53c22bdb27dc4c30e9c8a2ba9285642501437ae1232541fefb1eef9d8",
    "quad": "390a153c9989d8c9b2d3e02184d52fbb33b43c3c7aec34b3bbf880411f564272",
}
SAMPLE = "dx.op.sampleLevel.f32"
SITES = (121, 124, 124, 128, 131, 131)
FACES = tuple((6, 4, (v,)) for v in
              (0, 0x3f800000, 0x40000000, 0x40400000, 0x40800000, 0x40a00000))
UNKNOWN = None


def execute(region, coords, inputs, ids):
    """Interpret only selects and the old exact integer face decoder."""
    env = {}
    def value(a):
        if type(a) is not int:
            require(a[0] == 6 and a[1] == 4, "non-float coordinate or undefined operand")
            return a
        if a in env:
            return env[a]
        require(a in ids, "free slice operand")
        return inputs.get(ids[a], ("ssa", ids[a]))

    for op in region:
        if op.name == "select" and not op.traits:
            yes, no, flag = map(value, op.args)
            require(type(flag) is bool or flag is UNKNOWN, "unproved condition")
            item = UNKNOWN if flag is UNKNOWN else yes if flag else no
        elif op.name == "cast" and op.traits == (3, 3):
            src, = map(value, op.args)
            require(src is UNKNOWN or src in FACES, "inexact face conversion")
            item = UNKNOWN if src is UNKNOWN else FACES.index(src)
        elif op.name == "compare" and op.traits == (32,):
            face, constant = op.args
            num = value(face)
            require(constant in [(4, 3, (2*i,)) for i in range(6)]
                    and (num is UNKNOWN or type(num) is int), "unexpected face comparison")
            item = UNKNOWN if num is UNKNOWN else num == dx.integer(constant)
        elif op.name == "binary" and op.traits == (11,):
            x, y = map(value, op.args)
            require(all(v is UNKNOWN or type(v) is bool for v in (x, y)), "not a predicate union")
            item = UNKNOWN if x is UNKNOWN or y is UNKNOWN else x or y
        else:
            raise ValueError("unexpected decoder instruction")
        require(op.result is not None and op.result not in env, "reused slice result")
        env[op.result] = item
    return tuple(map(value, coords))


def partition(ops, original):
    sites = [(i, o) for i, o in enumerate(ops) if o.name == SAMPLE and o.block in SITES]
    require(tuple(o.block for _, o in sites) == SITES, "wrong sample sites")
    where = {op.result: n for n, op in enumerate(ops) if op.result is not None}
    require(len(where) == sum(o.result is not None for o in ops), "duplicate result")
    regions, excluded = {}, set()
    for i, sample in sites:
        body = ops[i-(20 if original else 15):i]
        if original:
            require(body[0].name == "cast" and body[0].traits == (3, 3), "missing decoder")
            end = where[body[0].args[0]]
            head = ops[end-4:end+1]
            require(len(head) == 5 and all(o.name == "select" for o in head), "face selector")
            body = head + body
        else:
            require(len(body) == 15 and all(o.name == "select" for o in body),
                    "expected only direct selects")
        require(all(o.block == sample.block and o.result is not None for o in body),
                "cross-block decoder or side effect")
        keys = {o.result for o in body}
        coords = sample.args[3:6]
        require(len(keys) == len(body) and keys.isdisjoint(excluded)
                and len(set(coords)) == 3 and set(coords) <= keys, "ambiguous decoder")
        excluded.update(keys)
        regions[sample.result] = (body, coords)
    keep = [op for op in ops if op.result not in excluded]
    ids = {op.result: n for n, op in enumerate(keep) if op.result is not None}

    def operand(v):
        if type(v) is not int:
            return v
        require(v in ids, "decoder output escaped")
        return ids[v]

    trace, slices = [], []
    for op in keep:
        args = list(op.args)
        if op.result in regions:
            slices.append(regions[op.result])
            args[3:6] = [("cube", len(slices), axis) for axis in range(3)]
        trace.append((op.block, op.name, op.traits, tuple(map(operand, args)), op.result is not None))
    return trace, slices, ids


def truth_table(left, right, names, old, new):
    require(len(names) == len(set(names)) == 5, "non-independent predicate names")
    outcomes = Counter()
    for combination in product((False, True, UNKNOWN), repeat=5):
        inputs = dict(zip(names, combination))
        a = execute(*left, inputs, old)
        b = execute(*right, inputs, new)
        require(a == b, "direction differs for predicate combination")
        outcomes[a] += 1
    return outcomes


def compare(a, b):
    require((a.rows, a.accesses, a.deps, a.abi) == (b.rows, b.accesses, b.deps, b.abi),
            "changed stage interface")
    trace, left, old = partition(a.ops, True)
    other, right, new = partition(b.ops, False)
    require(trace == other, "changed residual instructions, edges or side effects")
    result = []
    for k, (x, y) in enumerate(zip(left, right, strict=True)):
        names = [old[op.args[2]] for op in x[0][:5]]
        outcomes = truth_table(x, y, names, old, new)
        require(len(outcomes) == 7 and (UNKNOWN,)*3 in outcomes, "missing face or poison")
        result.append(dict(block=SITES[k], combinations=sum(outcomes.values()),
                           poison=outcomes[(UNKNOWN,)*3]))
    return dict(before=len(a.ops), after=len(b.ops), residual=len(trace), samples=result)


def audit(control, trial):
    old, new = [(d/"settings.txt").read_text(encoding="ascii").splitlines() for d in (control, trial)]
    require(sorted(new) == sorted([*old, "LARP_CUBE_DIRECTION=1"]), "other setting changed")
    log = trial.with_suffix(".log").read_text(encoding="utf-8-sig")
    require("observed_bindings ... ok" in log and "test result: ok. 1 passed; 0 failed;" in log
            and not (trial/"declined.txt").read_bytes(), "missing SDK receipt")
    result = {}
    for form, pin in CONTROLS.items():
        filename = f"{SOURCE}.{form}.dxil"
        a, b = [(d/filename).read_bytes() for d in (control, trial)]
        require(sha256(a).hexdigest() == pin, "wrong pixel control")
        result[form] = dict(control=pin, trial=sha256(b).hexdigest(),
                            **compare(dx.parse(a, False), dx.parse(b, False)))
    return dict(score=False, programs=result)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("control", type=Path)
    cli.add_argument("trial", type=Path)
    cli.add_argument("--out", type=Path)
    args = cli.parse_args()
    report = json.dumps(audit(args.control, args.trial), sort_keys=True, indent=2)
    if args.out:
        with args.out.open("x", encoding="ascii") as file:
            print(report, file=file)
    print(report)
