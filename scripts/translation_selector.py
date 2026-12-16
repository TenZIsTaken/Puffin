"""Check two scalar selector rewrites in private, SDK-validated CS archives.

python -IB scripts/translation_selector.py CONTROL_DIR TRIAL_DIR [--out NEW.json]

Read only the two pinned observed-01/adaptive-01 controls and corresponding
<hash>.base.dxil trials. Interpret all 32 keys through the actual control
edges and the selected PHI. Require one internal immutable table and exactly
one GEP/load at the old entry with a direct branch to the retained join.
Check the entire remaining operation stream, including all edges and uses.

This is a structural proof conditional on defined selector inputs and valid
DXIL. It cannot establish SDK acceptance, dispatch coverage, device output,
the behavior of undefined source expressions, or timing. No compiler, device,
or external disassembler is invoked. No output tables are exported.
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
import translation_hot_tables as hot
import translation_mesh_link_audit as dx
from translation_mesh_link_audit import Op, require
from translation_pixel_projection import num


CONTROL = {
    "5cf00dc39042edaf": "00c5f9e4befcb7918092fbc0c6e47bf64d94e30355de87353cf243ab70a1e696",
    "940c2635dc1312f4": "a08777e09351a10d1b0891f90ac7e8da569d134b48d083df1cf3855168603f6d",
}
NAME = "puffin.select.0"
I32 = 3
SIZE = 32
CASES = 26


@dataclass(frozen=True)
class Ladder:
    head: int
    join: int
    key: int
    first: int
    phi: int
    outputs: tuple


def word(v):
    require(type(v) is tuple and v[:2] == (4, I32), "expected literal i32")
    x = dx.integer(v)
    require(-(1 << 31) <= x < 1 << 31 and v[2][0] != 1, "noncanonical i32")
    return x & 0xffffffff


def interpret(blocks, head, join, incoming, key, index):
    """Walk the actual true/false edges. Both operands of each select must
    be defined, even when the selected arm is constant for this key.
    """
    env = {key: index}

    def value(v, ty=int):
        x = env.get(v) if type(v) is int else word(v)
        require(type(x) is ty, "unknown, external or mistyped selector operand")
        return x

    b = head
    for _ in range(CASES+1):
        body = blocks[b]
        for op in (body[-2:-1] if b == head else body[:-1]):
            require(op.result is not None and op.result not in env, "invalid selector definition")
            if op.name == "compare" and op.traits in ((32,), (33,)):
                a, c = op.args
                x = (value(a) == value(c)) == (op.traits == (32,))
            elif op.name == "binary" and op.traits == (10,):
                a, c = op.args
                x = value(a, bool) & value(c, bool)
            elif op.name == "select" and not op.traits:
                yes, no, predicate = op.args
                pair = value(yes), value(no)
                x = pair[0 if value(predicate, bool) else 1]
            else:
                raise ValueError("effect or unknown selector operation")
            env[op.result] = x
        branch = body[-1]
        if branch.args:
            cond, = branch.args
            b = branch.traits[0 if value(cond, bool) else 1]
        else:
            require(branch.traits == (join,) and b in incoming, "bad exit edge")
            return value(incoming[b])
    raise ValueError("selector did not terminate")


def ladder(ops):
    blocks, preds, defs = defaultdict(list), defaultdict(list), {}
    for op in ops:
        block = blocks[op.block]
        require(not block or block[-1].name != "term", "after terminator")
        block.append(op)
        if op.result is not None:
            require(type(op.result) is int and op.result >= 0 and op.result not in defs,
                    "invalid SSA result")
            defs[op.result] = op
        if op.name == "term":
            for dst in op.traits:
                preds[dst].append(op.block)
    require(all(b[-1].name == "term" for b in blocks.values())
            and preds.keys() <= blocks.keys(), "incomplete CFG")
    joins = [i for i, op in enumerate(ops) if op.name == "phi" and len(op.args) == CASES+1]
    require(len(joins) == 1, "ambiguous or missing ladder result")
    at, = joins
    phi = ops[at]
    join = phi.block
    head = join - (2*CASES+1)
    tail = join - 1
    exits = (*range(head+1, tail, 2), tail)
    require(head >= 0 and len(blocks[join]) >= 2 and blocks[join][0] == phi
            and blocks[join][1].name != "phi" and phi.result is not None
            and phi.traits == (I32, *exits) and tuple(preds[join]) == exits,
            "unexpected join or PHI predecessors")
    require(len(blocks[head]) >= 3, "missing head")
    first = ops.index(blocks[head][-2])
    key = ops[first].args[-1]
    mask = defs.get(key)
    require(mask and mask.block == head and mask in blocks[head][:-2]
            and mask.name == "binary" and mask.traits == (10,) and len(mask.args) == 2
            and mask.args[0] == num(31) and mask.args[1] in defs,
            "selector is not the original masked i32")
    labels = set()
    for i in range(CASES):
        b = head+2*i
        require(len(blocks[b]) >= 2 and (i == 0 or len(blocks[b]) == 2),
                "unexpected branch body")
        cmp, edge = blocks[b][-2:]
        label = word(cmp.args[0])
        require(label < SIZE and label not in labels and cmp.name == "compare"
                and cmp.traits == (33,) and cmp.args == (num(label), key)
                and cmp.result is not None
                and edge == Op(b, "term", (b+2, b+1), (cmp.result,), None)
                and preds[b+1] == preds[b+2] == [b]
                and blocks[b+1] == [Op(b+1, "term", (join,), (), None)],
                "wrong test, side entry, effect or side exit")
        labels.add(label)
        word(phi.args[i])
    require(len(blocks[tail]) == 10 and blocks[tail][-1] == Op(tail, "term", (join,), (), None)
            and blocks[tail][-2].result == phi.args[-1], "unexpected default arm")
    removed = {o.result for o in ops[first:at] if o.result is not None}
    residual = ops[:first]+ops[at+1:]
    require(all(not removed.intersection(o.args) for o in residual)
            and any(phi.result in o.args for o in residual), "escaped condition or unused result")
    incoming = dict(zip(exits, phi.args))
    outputs = tuple(interpret(blocks, head, join, incoming, key, n) for n in range(SIZE))
    return Ladder(head, join, key, first, at, outputs)


def project(ops, site, array):
    """Keep the result's abstract identity, remap every surviving label.

    The one negative result is a local placeholder for the new pointer.
    Instruction ordinals later resolve every SSA reference including forward
    edges and values on backedges.
    """
    def label(b):
        require(not site.head < b < site.join, "residual edge into removed block")
        return b if b <= site.head else b-(site.join-site.head-1)

    result = ops[site.phi].result
    out = []
    for i, op in enumerate(ops):
        if i == site.first:
            out.extend([
                Op(site.head, "gep", (0, array), (("symbol", NAME), num(0), site.key), -1),
                Op(site.head, "load", (I32, 3, 0), (-1,), result),
                Op(site.head, "term", (label(site.join),), (), None),
            ])
        if site.first <= i <= site.phi:
            continue
        traits = op.traits
        if op.name == "term":
            traits = tuple(map(label, traits))
        elif op.name == "phi":
            traits = (traits[0], *map(label, traits[1:]))
        out.append(replace(op, block=label(op.block), traits=traits))
    return out


def compare_ops(before, after, site, array, table):
    require(site.outputs == table and len(table) == SIZE, "selector table differs")
    expected = project(before, site, array)
    require(len(expected) == len(after), "unexpected operation count")
    require(all((o.result is None or o.result >= 0) and all(
        type(v) is not int or v >= 0 for v in o.args) for o in after), "invalid SSA index")
    try:
        for i, (a, b) in enumerate(zip(hot.model.normalized(expected),
                                       hot.model.normalized(after), strict=True)):
            require(a == b, f"changed operation, operand or edge at {i}")
    except KeyError as error:
        raise ValueError("missing SSA definition") from error
    return dict(keys_checked=SIZE, conditions=CASES, original_blocks=before[-1].block+1,
                trial_blocks=after[-1].block+1, original_ops=len(before), trial_ops=len(after),
                surviving_phi_edges=sum(len(o.args) for o in after if o.name == "phi"),
                result_uses=sum(o.args.count(before[site.phi].result) for o in before))


def check_types(old, new, array):
    """Only three types can appear before finish_resources constructs the
    metadata types. All existing function body type references stay put.
    """
    n, = old[0][1]
    require(I32 < array <= n and old[0][0] == 1, "bad array type position")
    expected = [(1, (n+3,))]
    pos = 0
    for kind, args in old[1:]:
        if pos >= array:
            if kind in (8, 11, 12):
                j = int(kind != 8)
                args = tuple(v+3 if i == j and v >= array else v for i, v in enumerate(args))
            elif kind == 20:
                args = (args[0], *(v+3 if v >= array else v for v in args[1:]))
            else:
                require(kind in (7, 19), "unexpected late type")
        expected.append((kind, args))
        if kind != 19:
            pos += 1
            if pos == array:
                expected.extend([(11, (SIZE, I32)), (8, (array, 0)), (8, (I32, 0))])
    require(pos == n and expected == new, "unexpected type change")


def abi(old, new):
    """Locate the one internal global and reconstruct the other records,
    accounting for global, initializer and late metadata renumbering.
    """
    t, values, decl = dx.declarations(old)
    _, trial, after = dx.declarations(new)
    require(t[I32] == (7, (32,)) and len(after[0]) == len(decl[0])+1
            and after[0][:-1] == decl[0] and after[1:] == decl[1:], "changed declarations")
    name, array, attr, init, linkage, align, section = after[0][-1]
    require((name, attr, linkage, align, section) == (NAME, 3, 3, 3, 0)
            and init and init[:2] == (7, array) and len(init[2]) == SIZE,
            "wrong global name, address space, mutability, linkage, alignment or initializer")
    table = tuple(map(word, init[2]))
    check_types(old[17], new[17], array)
    require(max(a[0] for k, a in old[8] if k in (7, 8)) < array, "body type shift")
    # No additional globals, declarations, symbols, unused constants or
    # metadata. The new aggregate must contain the original i32 literals.
    global_id = len(decl[0])
    symbols = [bytes(a[1:]) for k, a in old[14]]
    symbols.insert(global_id, NAME.encode())
    require(new[14] == [(1, (i, *s)) for i, s in enumerate(symbols)], "changed symbols")
    first_func = next(i for i, (k, _) in enumerate(old[8]) if k == 8)
    init_id = new[8][first_func][1][2]-1
    require(len(symbols) <= init_id < len(trial) and trial[init_id] == init,
            "invalid initializer position")
    g = (7, (array, 3, init_id+1, 3, 3, 0))
    require(new[8] == old[8][:first_func]+[g]+old[8][first_func:], "module declarations")

    def value_id(v):
        v += v >= global_id
        return v + (v >= init_id)

    def ty(v):
        return v+3 if v >= array else v

    metadata = [(k, (ty(a[0]), value_id(a[1])) if k == 2 else a) for k, a in old[15]]
    require(metadata == new[15], "changed metadata")
    operands = {v: value_id(i) for i, v in values.items() if v[0] == 4}
    ids = tuple(operands[v] for v in init[2])
    require(max(ids) < init_id, "initializer forward reference")
    consts = []
    typ = None
    for k, args in old[11]:
        if k == 1:
            typ = ty(args[0])
        else:
            consts.append((typ, k, tuple(map(value_id, args)) if k == 7 else args))
    consts.insert(init_id-len(symbols), (array, 7, ids))
    pool, typ = [], None
    for kind, code, args in consts:
        if kind != typ:
            pool.append((1, (kind,)))
            typ = kind
        pool.append((code, args))
    require(new[11] == pool, "unrelated constant pool change")
    return array, table


def decode(data):
    chunks, rec = hot.parts(data, "Cs")
    types, values, _ = dx.declarations(rec)
    require(set(rec) == {8, 9, 10, 11, 12, 14, 15, 17}
            and all(1 not in args[1::2] for k, args in rec[12] if k == 16),
            "unsupported bitcode or PHI encoding")
    return chunks, rec, hot.instructions(rec, types, values)


def compare(source, before, after):
    require(CONTROL.get(source) == sha256(before).hexdigest(), "wrong adaptive control")
    try:
        chunks, old, ops = decode(before)
        other, new, trial = decode(after)
        require(chunks == other, "non-DXIL container change")
        site = ladder(ops)
        array, table = abi(old, new)
        proof = compare_ops(ops, trial, site, array, table)
    except (IndexError, KeyError, StopIteration, TypeError, struct.error) as error:
        raise ValueError("unsupported selector module") from error
    return dict(control_sha256=CONTROL[source], trial_sha256=sha256(after).hexdigest(), **proof)


def audit(control, trial):
    programs = {}
    for source in CONTROL:
        name = source+".base.dxil"
        try:
            programs[source] = compare(source, hot.joint.read(control/name), hot.joint.read(trial/name))
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from error
    return dict(scope="Static scalar selectors only, conditional on defined inputs. "
                "No wave rewrite, device validation or timing.", programs=programs)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("control", type=Path)
    parser.add_argument("trial", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    try:
        report = json.dumps(audit(args.control, args.trial), indent=2, sort_keys=True)
        if args.out:
            with args.out.open("x", encoding="utf-8") as stream:
                print(report, file=stream)
        else:
            print(report)
    except (ValueError, OSError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
